import assert from 'node:assert/strict';
import test from 'node:test';
import { bylineOf, copiesLabel, copyFromHash, libraryPapers, paperOfCopy, paperOfWork } from '../src/lib/library.ts';

const copy = (id, over = {}) => ({ id, work: null, path: `paper-${id}.pdf`, format: 'pdf', version: 'unknown', page_count: 10, identified_by: 'doi', extract_error: null, ...over });
const work = (id, over = {}) => ({ id, title: `Work ${id}`, year: 2020, kind: 'article', venue: null, authors: [{ id: 1, name: 'Ada Lovelace' }], author_count: 1, cited_by_count: 3, in_library: true, mark: null, tags: [], ...over });

test('should open the first PDF when an entry has an EPUB before it', () => {
  const [paper] = libraryPapers([{ title: 'T', work: work(5), copies: [copy(1, { format: 'epub' }), copy(2)], reading_state: null }]);
  assert.equal(paper.copy.id, 2);
  assert.deepEqual(paper.copies.map((item) => item.id), [2, 1]);
});

test('should keep an EPUB-only entry and open its file when no PDF exists', () => {
  const [paper] = libraryPapers([{ title: 'Book', work: null, copies: [copy(3, { format: 'epub' })], reading_state: null }]);
  assert.equal(paper.copy.id, 3);
});

test('should drop an entry when it has no files', () => {
  assert.deepEqual(libraryPapers([{ title: 'Ghost', work: work(1), copies: [], reading_state: null }]), []);
});

test('should take authors, year and reading status from the work when it is identified', () => {
  const [paper] = libraryPapers([{ title: 'T', work: work(5, { author_count: 4 }), copies: [copy(1)], reading_state: { status: 'reading', updated_at: 'x' } }]);
  assert.deepEqual(paper.authors, ['Ada Lovelace']);
  assert.equal(paper.authorCount, 4);
  assert.equal(paper.year, 2020);
  assert.equal(paper.readingStatus, 'reading');
});

test('should leave authors empty and year null when the file is unidentified', () => {
  const [paper] = libraryPapers([{ title: 'Stem', work: null, copies: [copy(1)], reading_state: null }]);
  assert.deepEqual([paper.authors, paper.authorCount, paper.year, paper.readingStatus], [[], 0, null, null]);
  assert.equal(bylineOf(paper), 'Unknown author');
});

test('should find a paper by any of its copies and by its work', () => {
  const papers = libraryPapers([{ title: 'T', work: work(5), copies: [copy(1), copy(2)], reading_state: null }]);
  assert.equal(paperOfCopy(papers, 2), papers[0]);
  assert.equal(paperOfCopy(papers, 9), undefined);
  assert.equal(paperOfWork(papers, 5), papers[0]);
  assert.equal(paperOfWork(papers, 6), undefined);
});

test('should count copies only when there is more than one', () => {
  assert.equal(copiesLabel({ copies: [copy(1)] }), null);
  assert.equal(copiesLabel({ copies: [copy(1), copy(2)] }), '2 copies');
});

test('should say how many authors are hidden when the card carries only the first few', () => {
  assert.equal(bylineOf({ authors: ['A', 'B'], authorCount: 5 }), 'A, B and 3 more');
  assert.equal(bylineOf({ authors: ['A', 'B'], authorCount: 2 }), 'A, B');
});

test('should read a positive copy number from the hash and refuse anything else', () => {
  assert.equal(copyFromHash('#copy=89'), 89);
  assert.equal(copyFromHash('copy=1'), 1);
  for (const hash of ['', '#home', '#copy=', '#copy=0', '#copy=-3', '#copy=1.5', '#copy=abc', '#copy=07', '#copy=99999999999999999999']) {
    assert.equal(copyFromHash(hash), null, hash);
  }
});
