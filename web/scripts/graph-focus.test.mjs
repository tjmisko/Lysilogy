import assert from 'node:assert/strict';
import test from 'node:test';
import {
  byline, curate, isNewTagName, matchingTags, newTagColor, nextMark, nextPane, nextSince, popFocus, pushFocus,
  sinceChoices, stepItem, toggleTag, yearBars,
} from '../src/lib/graphFocus.ts';
import { filterNodes, memberNodes } from '../src/lib/citationLayout.ts';

const work = (id) => ({ kind: 'work', id });
const person = (id) => ({ kind: 'person', id });
const tag = (id, name, color = '#000000') => ({ id, name, color, work_count: 0, created_at: '', updated_at: '' });
const card = (id, over = {}) => ({ id, title: `Work ${id}`, year: 2000 + id, kind: null, venue: null, authors: [], author_count: 0, cited_by_count: id, in_library: false, mark: null, tags: [], ...over });

test('should push a new focus and leave the trail alone when the focus is already on top', () => {
  const trail = pushFocus([work(1)], person(1));
  assert.deepEqual(trail, [work(1), person(1)]);
  assert.deepEqual(pushFocus(trail, person(1)), trail);
  assert.deepEqual(pushFocus(trail, work(1)), [work(1), person(1), work(1)], 'the same id of another kind is a new focus');
});

test('should keep the first focus when going back past the start', () => {
  assert.deepEqual(popFocus([work(1), person(2)]), [work(1)]);
  assert.deepEqual(popFocus([work(1)]), [work(1)]);
  assert.deepEqual(popFocus([]), []);
});

test('should cycle marks through pinned, downplayed and hidden back to none', () => {
  assert.equal(nextMark(null), 'pinned');
  assert.equal(nextMark('pinned'), 'downplayed');
  assert.equal(nextMark('downplayed'), 'hidden');
  assert.equal(nextMark('hidden'), null);
});

test('should lay changed marks and tags over a card and leave other cards as they are', () => {
  const curation = new Map([[1, { mark: 'hidden', tags: [3] }]]);
  assert.deepEqual(curate(card(1), curation), card(1, { mark: 'hidden', tags: [3] }));
  const other = card(2, { mark: 'pinned' });
  assert.equal(curate(other, curation), other);
});

test('should add a missing tag and remove a present one when toggling', () => {
  assert.deepEqual(toggleTag([1, 2], 3), [1, 2, 3]);
  assert.deepEqual(toggleTag([1, 2], 1), [2]);
  assert.deepEqual(toggleTag([], 5), [5]);
});

test('should match tags by every term ignoring case and sort them by name', () => {
  const tags = [tag(1, 'Theory of mind'), tag(2, 'Alignment'), tag(3, 'mind reading')];
  assert.deepEqual(matchingTags(tags, '').map((t) => t.id), [2, 3, 1]);
  assert.deepEqual(matchingTags(tags, 'MIND').map((t) => t.id), [3, 1]);
  assert.deepEqual(matchingTags(tags, 'mind theory').map((t) => t.id), [1]);
  assert.deepEqual(matchingTags(tags, 'zzz'), []);
});

test('should treat a blank or existing name as no new tag whatever its case or spacing', () => {
  const tags = [tag(1, 'Alignment')];
  assert.equal(isNewTagName(tags, '  '), false);
  assert.equal(isNewTagName(tags, ' alignment '), false);
  assert.equal(isNewTagName(tags, 'Alignment tax'), true);
});

test('should give a new tag an unused colour and reuse the palette when all are taken', () => {
  assert.equal(newTagColor([]), '#d9a441');
  assert.equal(newTagColor([tag(1, 'a', '#D9A441')]), '#5fa8d3', 'colours compare ignoring case');
  const full = ['#d9a441', '#5fa8d3', '#8cc084', '#d97a6c', '#b294d6', '#5cc8b8', '#e0c35a', '#d68fb5'].map((c, i) => tag(i, `t${i}`, c));
  assert.match(newTagColor(full), /^#[0-9a-f]{6}$/u);
});

test('should cycle the co-author window from all years through ten, five and two years back', () => {
  const choices = sinceChoices(2026);
  assert.deepEqual(choices, [null, 2016, 2021, 2024]);
  assert.equal(nextSince(null, choices), 2016);
  assert.equal(nextSince(2024, choices), null);
  assert.equal(nextSince(1999, choices), null, 'an unknown window starts over');
});

test('should skip empty panes when tabbing and stay put when every other pane is empty', () => {
  const pane = (key, n) => ({ key, title: key, items: Array.from({ length: n }, (_, i) => ({ kind: 'work', id: i, label: '', detail: '' })) });
  const panes = [pane('works', 2), pane('coauthors', 0), pane('venues', 1)];
  assert.equal(nextPane(panes, 0, 1), 2);
  assert.equal(nextPane(panes, 2, 1), 0);
  assert.equal(nextPane(panes, 0, -1), 2);
  assert.equal(nextPane([pane('works', 3), pane('none', 0)], 0, 1), 0);
});

test('should clamp item steps to the pane and to zero when the pane is empty or missing', () => {
  const pane = { key: 'p', title: 'p', items: [1, 2, 3].map((id) => ({ kind: 'work', id, label: '', detail: '' })) };
  assert.equal(stepItem(pane, 0, 1), 1);
  assert.equal(stepItem(pane, 2, 10), 2);
  assert.equal(stepItem(pane, 0, -1), 0);
  assert.equal(stepItem(undefined, 4, 1), 0);
});

test('should space year bars linearly and scale them to the busiest year', () => {
  const { bars, first, last } = yearBars([
    { year: 2000, work_count: 4, library_count: 1 },
    { year: 2003, work_count: 2, library_count: 2 },
  ], 400, 100);
  assert.equal(first, 2000);
  assert.equal(last, 2003);
  assert.deepEqual(bars.map((bar) => [bar.x, bar.height, bar.libraryHeight]), [[0, 100, 25], [300, 50, 50]]);
  assert.deepEqual(yearBars([], 400, 100), { bars: [], first: null, last: null });
});

test('should name the first authors and count the rest in a byline', () => {
  assert.equal(byline({ authors: [], author_count: 0 }), 'Unknown author');
  assert.equal(byline({ authors: [{ id: 1, name: 'Ada' }], author_count: 1 }), 'Ada');
  assert.equal(byline({ authors: [{ id: 1, name: 'Ada' }, { id: 2, name: 'Bo' }], author_count: 7 }), 'Ada, Bo and 5 more');
});

test('should make member nodes once per work and drop hidden ones when filtered', () => {
  const nodes = memberNodes([card(1), card(2, { mark: 'hidden', in_library: true }), card(1)]);
  assert.deepEqual(nodes.map((node) => [node.id, node.role, node.inLibrary]), [[1, 'member', false], [2, 'member', true]]);
  assert.deepEqual(filterNodes(nodes, 'all').map((node) => node.id), [1]);
});

test('should keep hidden works when asked to show them', () => {
  const nodes = memberNodes([card(1), card(2, { mark: 'hidden' })]);
  assert.deepEqual(filterNodes(nodes, 'all', true).map((node) => node.id), [1, 2]);
});
