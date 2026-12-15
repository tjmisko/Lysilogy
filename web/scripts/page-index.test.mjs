import assert from 'node:assert/strict';
import test from 'node:test';
import {
  highlightSpan, overlappingHighlights, pageSentences, readingIndexFromPages, selectionWords, wordsInRects,
} from '../src/lib/pageIndex.ts';

const boxesFor = (text, y = 10) => text.split(/\s+/u).filter(Boolean).map((_, at) => [20 + 30 * at, y, 45 + 30 * at, y + 10]);
const page = (number, first_word, text) => ({ number, width: 612, height: 792, first_word, text, boxes: boxesFor(text) });
const highlight = (page, start_word, end_word, origin = 'user') => ({ origin, passage: { page, start_word, end_word } });

const pages = [page(1, 0, 'One sentence here. Second one.\n\nNew block'), page(2, 7, 'Page two words')];

test('should number tokens with copy-wide word indices when pages are joined', () => {
  const index = readingIndexFromPages(pages);
  assert.deepEqual(index.tokens.map((token) => token.word), [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
  assert.equal(index.text.slice(index.tokens[7].start, index.tokens[7].end), 'Page');
  assert.equal(index.tokens[7].page, 2);
  assert.deepEqual(index.pages.map((item) => item.number), [1, 2]);
});

test('should sort pages by number when they arrive out of order', () => {
  const index = readingIndexFromPages([pages[1], pages[0]]);
  assert.equal(index.tokens[0].word, 0);
  assert.equal(index.pages[0].number, 1);
});

test('should split blocks into paragraphs and sentences when a blank line separates them', () => {
  const index = readingIndexFromPages(pages);
  const paragraphs = index.objects.paragraph.map((span) => index.text.slice(span.start, span.end));
  assert.deepEqual(paragraphs, ['One sentence here. Second one.', 'New block', 'Page two words']);
  const sentences = index.objects.sentence.map((span) => index.text.slice(span.start, span.end));
  assert.deepEqual(sentences, ['One sentence here.', 'Second one.', 'New block', 'Page two words']);
});

test('should split words as the server does when the text holds NEL or a byte order mark', () => {
  // Rust's split_whitespace splits at U+0085 and keeps U+FEFF inside a word; JavaScript's \\s does the opposite.
  const odd = { ...page(1, 0, 'a\u0085b\uFEFFc d'), boxes: [[0, 0, 1, 1], [2, 0, 3, 1], [4, 0, 5, 1]] };
  const index = readingIndexFromPages([odd]);
  assert.deepEqual(index.gaps, []);
  assert.deepEqual(index.tokens.map((token) => [token.text, token.word]), [['a', 0], ['b\uFEFFc', 1], ['d', 2]]);
});

test('should record a gap and keep the text when word boxes disagree with the text', () => {
  const broken = { ...page(1, 0, 'three words here'), boxes: [[0, 0, 1, 1]] };
  const index = readingIndexFromPages([broken]);
  assert.equal(index.text, 'three words here');
  assert.deepEqual(index.tokens, []);
  assert.deepEqual(index.gaps, [{ page: 1, reason: 'word positions unavailable' }]);
});

test('should record a gap when a page has no text layer', () => {
  const index = readingIndexFromPages([{ ...page(1, 0, ''), boxes: [] }]);
  assert.deepEqual(index.gaps, [{ page: 1, reason: 'no text layer' }]);
  assert.equal(index.pages[0].provenance, 'unavailable');
});

test('should keep a selection on its first page when it crosses a page break', () => {
  const index = readingIndexFromPages(pages);
  const start = index.tokens[5].start;
  const end = index.tokens[8].end;
  assert.deepEqual(selectionWords(index, { start, end }), { page: 1, start_word: 5, end_word: 6 });
});

test('should return null when a selection holds no words', () => {
  const index = readingIndexFromPages(pages);
  const gap = index.tokens[0].end;
  assert.equal(selectionWords(index, { start: gap, end: gap + 1 }), null);
});

test('should map a highlight back to its text span when its words are indexed', () => {
  const index = readingIndexFromPages(pages);
  const span = highlightSpan(index, highlight(2, 8, 9));
  assert.equal(index.text.slice(span.start, span.end), 'two words');
  assert.equal(highlightSpan(index, highlight(9, 500, 501)), null);
});

test('should find overlapping highlights on the same page only', () => {
  const marks = [highlight(1, 0, 2), highlight(1, 5, 6), highlight(2, 7, 9)];
  assert.deepEqual(overlappingHighlights(marks, { page: 1, start_word: 2, end_word: 4 }), [marks[0]]);
  assert.deepEqual(overlappingHighlights(marks, { page: 2, start_word: 0, end_word: 6 }), []);
});

test('should pick words whose centres fall inside the selected rectangles', () => {
  const index = readingIndexFromPages(pages);
  const rect = { x_min: 45, x_max: 110, y_min: 5, y_max: 25 };
  assert.deepEqual(wordsInRects(index, [{ page: 1, rect }]), { page: 1, start_word: 1, end_word: 2 });
  assert.equal(wordsInRects(index, []), null);
  assert.equal(wordsInRects(index, [{ page: 1, rect: { x_min: 900, x_max: 950, y_min: 0, y_max: 1 } }]), null);
});

test('should merge sentence boxes into one rectangle per line when marking pages', () => {
  const index = readingIndexFromPages(pages);
  const sentences = pageSentences(index, 1);
  assert.deepEqual(sentences.map((item) => [item.start_word, item.end_word]), [[0, 2], [3, 4], [5, 6]]);
  assert.equal(sentences[0].rects.length, 1);
  assert.equal(sentences[0].rects[0].x_min, 20);
  assert.deepEqual(pageSentences(index, 99), []);
});
