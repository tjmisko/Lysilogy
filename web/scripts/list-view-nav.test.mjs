import assert from 'node:assert/strict';
import test from 'node:test';
import { followsPrefix, timelineColumns, timelineYearMove, topicColumns, topicLayerMove } from '../src/lib/listViewNav.ts';
import { timeline, topicLayers } from '../src/lib/listViews.ts';

import { card, edge, node, model, reset } from './list-fixture.mjs';

const work = (id, year) => node('work', id, { workId: `w-${id}`, work: card(id, id, year) });
const topic = (id) => node('topic', id, { label: id });
const detail = (nodes, edges = [], citations = []) => {
  reset();
  return model(nodes, { edges, citations });
};

test('should land on the next layer topic header when l is pressed on a topic', () => {
  const d = detail([topic('a'), topic('b'), work('x', 2000)], [edge('a', 'b'), edge('a', 'x', 'covers')]);
  const model = topicLayers(d);
  assert.equal(topicLayerMove(model, 'a', 1), 'b');
  assert.equal(topicLayerMove(model, 'b', -1), 'a');
});

test('should step from a work to the header of the neighbouring layer when h or l is pressed on a work', () => {
  const d = detail([topic('a'), topic('b'), work('x', 2000)], [edge('a', 'b'), edge('a', 'x', 'covers')]);
  assert.equal(topicLayerMove(topicLayers(d), 'x', 1), 'b');
});

test('should stay put when h is pressed in the first layer or l in the last', () => {
  const d = detail([topic('a'), topic('b')], [edge('a', 'b')]);
  const model = topicLayers(d);
  assert.equal(topicLayerMove(model, 'a', -1), null);
  assert.equal(topicLayerMove(model, 'b', 1), null);
});

test('should clamp to the last topic when the next layer is shorter', () => {
  const d = detail([topic('a'), topic('b'), topic('c')], [edge('a', 'c')]);
  const model = topicLayers(d);
  // layer 0 holds a and b, layer 1 holds c
  assert.equal(topicLayerMove(model, 'b', 1), 'c');
});

test('should reach the Unfiled group as the last column when l is pressed past the last layer', () => {
  const d = detail([topic('a'), work('x', 2000)]);
  const model = topicLayers(d);
  assert.equal(topicLayerMove(model, 'a', 1), 'group:unfiled');
  assert.equal(topicLayerMove(model, 'group:unfiled', -1), 'a');
});

test('should ignore a cycle between topics when laying out columns', () => {
  const d = detail([topic('a'), topic('b')], [edge('a', 'b'), edge('b', 'a')]);
  const columns = topicColumns(topicLayers(d));
  assert.equal(columns.flat().length, 2);
});

test('should omit the works of a folded topic from its column', () => {
  const d = detail([topic('a'), work('x', 2000), work('y', 2001)], [edge('a', 'x', 'covers'), edge('a', 'y', 'covers')]);
  assert.deepEqual(topicColumns(topicLayers(d, new Set(['a']))), [['a']]);
  assert.deepEqual(topicColumns(topicLayers(d)), [['a', 'x', 'y']]);
});

test('should return null when the cursor is not in the Topics view', () => {
  const d = detail([topic('a')]);
  assert.equal(topicLayerMove(topicLayers(d), 'nope', 1), null);
  assert.equal(topicLayerMove(topicLayers(d), null, 1), null);
});

test('should move to the same depth in the next year when l is pressed', () => {
  const t = timeline(detail([work('a', 1990), work('b', 1990), work('c', 2000), work('d', 2000)]));
  const columns = timelineColumns(t.buckets, t.undated);
  assert.equal(timelineYearMove(columns, 'b', 1), 'd');
  assert.equal(timelineYearMove(columns, 'd', -1), 'b');
});

test('should clamp to the last work when the next year has fewer works', () => {
  const t = timeline(detail([work('a', 1990), work('b', 1990), work('c', 2000)]));
  assert.equal(timelineYearMove(timelineColumns(t.buckets, t.undated), 'b', 1), 'c');
});

test('should reach undated works as the last column and stop at the ends', () => {
  const t = timeline(detail([work('a', 1990), work('u', null)]));
  const columns = timelineColumns(t.buckets, t.undated);
  assert.equal(timelineYearMove(columns, 'a', 1), 'u');
  assert.equal(timelineYearMove(columns, 'u', 1), null);
  assert.equal(timelineYearMove(columns, 'a', -1), null);
});

test('should return null when the timeline is empty', () => {
  assert.equal(timelineYearMove([], null, 1), null);
  assert.deepEqual(timelineColumns([], []), []);
});

test('should derive citation links between members only, once, and not to itself', () => {
  const d = detail([work('a', 1990), work('b', 2000)], [], [['w-b', 'w-a'], ['w-b', 'w-a'], ['w-a', 'w-a'], ['w-b', 'w-zzz']]);
  assert.deepEqual(timeline(d).links, [{ from: 'b', to: 'a' }]);
});

test('should put undated works in one last column after the years', () => {
  const t = timeline(detail([work('b', 1991), work('u', null), work('a', 1990), work('v', null)]));
  assert.deepEqual(timelineColumns(t.buckets, t.undated), [['a'], ['b'], ['u', 'v']]);
});

test('should not treat a key as following a prefix when no prefix key was pressed since load', () => {
  // performance.now() starts near 0 on a fresh page, inside the 800 ms window of a 0 timestamp.
  assert.equal(followsPrefix(null, 5, 800), false);
  assert.equal(followsPrefix(null, 0, 800), false);
});

test('should treat a key as following a prefix when it arrives inside the window', () => {
  assert.equal(followsPrefix(1000, 1799, 800), true);
  assert.equal(followsPrefix(0, 10, 800), true, 'a prefix pressed at time 0 still counts');
});

test('should release the key when the window has passed', () => {
  assert.equal(followsPrefix(1000, 1800, 800), false);
  assert.equal(followsPrefix(1000, 5000, 800), false);
});
