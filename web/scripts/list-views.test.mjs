import assert from 'node:assert/strict';
import test from 'node:test';
import {
  SORT_CYCLE, UNFILED_KEY, filterRows, foldClose, foldCloseAll, foldOpen, foldOpenAll, foldToggle,
  graphModel, graphPlacements, groupByTopic, itemRows, listModel, nextSort, nextUp, nextView, parseView, progressStrip, pruneFolds,
  sequenceRows, statusGlyph, timeline, titleKey, topicLayers, countsLabel,
} from '../src/lib/listViews.ts';

import { claim, edge, ids, model as detail, reset, sample, topic, work } from './list-fixture.mjs';

test('should number rows from one in manual order when sorting manually', () => {
  const rows = sequenceRows(sample());
  assert.deepEqual(ids(rows), ['a', 'b', 'c', 'd']);
  assert.deepEqual(rows.map((row) => row.ordinal), [1, 2, 3, 4]);
});

test('should step through every sort and wrap when cycling sorts', () => {
  assert.equal(SORT_CYCLE.length, 8);
  let sort = 'manual';
  const seen = [];
  for (let i = 0; i < SORT_CYCLE.length; i += 1) { seen.push(sort); sort = nextSort(sort); }
  assert.deepEqual(seen, [...SORT_CYCLE]);
  assert.equal(sort, 'manual');
  assert.equal(nextSort('bogus'), 'manual');
});

test('should wrap views and fall back to sequence when the view is out of range', () => {
  assert.equal(nextView(1), 2);
  assert.equal(nextView(5), 1);
  assert.equal(parseView('5'), 5);
  assert.equal(parseView(' 3 '), 3);
  for (const bad of ['0', '6', '7', 'x', '', ' ', null, undefined, 2.5, '1e0x', -1]) assert.equal(parseView(bad), 1);
});

test('should put unknown years last in both year orders', () => {
  const d = sample();
  assert.deepEqual(ids(sequenceRows(d, { sort: 'year_asc' })), ['a', 'b', 'd', 'c']);
  assert.deepEqual(ids(sequenceRows(d, { sort: 'year_desc' })), ['d', 'a', 'b', 'c']);
});

test('should reverse the sorted order when reverse is set', () => {
  assert.deepEqual(ids(sequenceRows(sample(), { reverse: true })), ['d', 'c', 'b', 'a']);
  assert.deepEqual(ids(sequenceRows(sample(), { sort: 'year_asc', reverse: true })), ['c', 'd', 'b', 'a']);
});

test('should sort by title key ignoring case and punctuation', () => {
  assert.deepEqual(ids(sequenceRows(sample(), { sort: 'title' })), ['a', 'b', 'd', 'c']);
  assert.equal(titleKey('  Dé-ep   RL! '), 'dé ep rl');
  assert.equal(titleKey('日本語 タイトル'), '日本語 タイトル');
});

test('should sort active work first when sorting by status', () => {
  assert.deepEqual(ids(sequenceRows(sample(), { sort: 'status' })), ['b', 'c', 'd', 'a']);
});

test('should sort newest added first when sorting by added', () => {
  assert.deepEqual(ids(sequenceRows(sample(), { sort: 'added' })), ['d', 'c', 'b', 'a']);
});

test('should sort by citations received when sorting by prominence', () => {
  const rows = sequenceRows(sample(), { sort: 'prominence' });
  assert.deepEqual(ids(rows).slice(0, 2), ['a', 'b']);
});

test('should place cited work before citing work when sorting topologically', () => {
  const order = ids(sequenceRows(sample(), { sort: 'topological' }));
  assert.ok(order.indexOf('a') < order.indexOf('b'));
  assert.ok(order.indexOf('b') < order.indexOf('d'));
});

test('should honor a prerequisite edge over a citation when sorting topologically', () => {
  reset();
  const d = detail([work('x', 'X', 2000), work('y', 'Y', 2001)], { edges: [edge('y', 'x')], citations: [['w-y', 'w-x']] });
  assert.deepEqual(ids(sequenceRows(d, { sort: 'topological' })), ['y', 'x']);
});

test('should match every term across title, author, topic, note, year and status when filtering', () => {
  const d = sample();
  assert.deepEqual(ids(sequenceRows(d, { filter: 'instruct' })), ['d']);
  assert.deepEqual(ids(sequenceRows(d, { filter: 'annbson' })), ['b']);
  assert.deepEqual(ids(sequenceRows(d, { filter: 'reward 2017' })), ['b']);
  assert.deepEqual(ids(sequenceRows(d, { filter: 'READ' })).sort(), ['a', 'b', 'c', 'd']);
  assert.deepEqual(ids(sequenceRows(d, { filter: 'reading' })), ['b']);
  assert.deepEqual(ids(sequenceRows(d, { filter: 'nothing like this' })), []);
});

test('should keep every row and renumber filtered rows when the filter is blank', () => {
  assert.equal(sequenceRows(sample(), { filter: '   ' }).length, 4);
  assert.deepEqual(sequenceRows(sample(), { filter: 'zebra' }).map((row) => row.ordinal), [1]);
  assert.deepEqual(filterRows([], 'x'), []);
});

test('should match filters case-insensitively across unicode forms', () => {
  reset();
  const d = detail([work('u', 'Über-Modelle für Ärzte', 2020)]);
  assert.equal(sequenceRows(d, { filter: 'ÜBER' }).length, 1);
  assert.equal(sequenceRows(d, { filter: 'ärzte' }).length, 1);
});

test('should show claims and leave topics out of the sequence', () => {
  reset();
  const d = detail([topic('t', 'T'), claim('c', 'A claimed paper'), work('a', 'A work', 2021)]);
  const rows = sequenceRows(d);
  assert.deepEqual(ids(rows), ['c', 'a']);
  assert.equal(rows[0].kind, 'claim');
  assert.equal(rows[0].title, 'A claimed paper');
  assert.equal(rows[0].status, 'unread');
  assert.equal(rows[0].workId, null);
});

test('should fall back to Untitled when a work has no title', () => {
  reset();
  const d = detail([work('n', '  ', null), topic('t', null), claim('c', '')]);
  assert.deepEqual(itemRows(d).map((row) => row.title), ['Untitled', 'Untitled']);
});

test('should report whether each row is in the library and its topics', () => {
  const rows = itemRows(sample());
  assert.deepEqual(rows.map((row) => row.held), [true, false, false, false]);
  assert.deepEqual(rows[1].topics, ['Reward models']);
  assert.deepEqual(rows[1].authors, ['Annbson']);
});

test('should map status to glyphs', () => {
  assert.deepEqual(['unread', 'reading', 'read'].map(statusGlyph), ['○', '◐', '●']);
});

test('should group rows under their first topic by position and leave the rest unfiled', () => {
  const d = sample();
  const groups = groupByTopic(d, sequenceRows(d), foldOpenAll());
  assert.deepEqual(groups.map((g) => [g.key, ids(g.rows)]), [['tA', ['a']], ['tB', ['b', 'd']], [UNFILED_KEY, ['c']]]);
});

test('should file a work once when it sits under several topics', () => {
  const d = sample();
  d.edges.push(edge('tA', 'b', 'covers'));
  const groups = groupByTopic(d, sequenceRows(d), foldOpenAll());
  assert.deepEqual(groups.map((g) => ids(g.rows)), [['a', 'b'], ['d'], ['c']]);
});

test('should hide rows of folded groups and empty groups on request', () => {
  const d = sample();
  const folded = foldClose(foldOpenAll(), 'tB');
  const groups = groupByTopic(d, sequenceRows(d), folded);
  assert.deepEqual(groups.find((g) => g.key === 'tB').visible, []);
  assert.equal(groups.find((g) => g.key === 'tB').rows.length, 2);
  const filtered = groupByTopic(d, sequenceRows(d, { filter: 'zebra' }), foldOpenAll(), true);
  assert.deepEqual(filtered.map((g) => g.key), [UNFILED_KEY]);
  assert.equal(groupByTopic(d, sequenceRows(d, { filter: 'zebra' }), foldOpenAll()).length, 3);
});

test('should offer an unfiled group when the list has no topics at all', () => {
  reset();
  const d = detail([]);
  assert.deepEqual(groupByTopic(d, [], foldOpenAll()).map((g) => g.key), [UNFILED_KEY]);
});

test('should open, close, toggle and reset folds without mutating the old state', () => {
  const none = foldOpenAll();
  const one = foldClose(none, 'tA');
  assert.equal(none.size, 0);
  assert.deepEqual([...one], ['tA']);
  assert.deepEqual([...foldClose(one, 'tA')], ['tA']);
  assert.equal(foldToggle(one, 'tA').size, 0);
  assert.deepEqual([...foldToggle(none, 'tB')], ['tB']);
  assert.equal(foldOpen(one, 'tA').size, 0);
  assert.equal(foldOpen(one, 'other').size, 1);
  assert.deepEqual([...foldCloseAll(['x', 'y'])].sort(), ['x', 'y']);
});

test('should forget folds of topics that were deleted', () => {
  const d = sample();
  const pruned = pruneFolds(new Set(['tA', 'gone', UNFILED_KEY]), d);
  assert.deepEqual([...pruned].sort(), ['tA', UNFILED_KEY].sort());
});

test('should layer topics by longest path and list their own works', () => {
  const d = sample();
  const { layers, unfiled } = topicLayers(d);
  assert.deepEqual(layers.map((layer) => layer.map((e) => e.topic.id)), [['tA'], ['tB']]);
  assert.deepEqual(ids(layers[1][0].works), ['b', 'd']);
  assert.deepEqual(layers[1][0].progress, { unread: 1, reading: 1, read: 0 });
  assert.deepEqual(ids(unfiled.rows), ['c']);
});

test('should push a topic below every topic that must come before it', () => {
  reset();
  const d = detail([topic('a', 'A'), topic('b', 'B'), topic('c', 'C')], {
    edges: [edge('a', 'b', 'subtopic'), edge('b', 'c'), edge('a', 'c')],
  });
  assert.deepEqual(topicLayers(d).layers.map((layer) => layer.map((e) => e.topic.id)), [['a'], ['b'], ['c']]);
});

test('should not loop forever when stored topic edges cycle', () => {
  reset();
  const d = detail([topic('a', 'A'), topic('b', 'B')], { edges: [edge('a', 'b'), edge('b', 'a')] });
  const flat = topicLayers(d).layers.flat();
  assert.equal(flat.length, 2);
});

test('should mark folded topics and omit unfiled when every work is filed', () => {
  const d = sample();
  d.edges.push(edge('tA', 'c', 'covers'));
  const result = topicLayers(d, foldClose(foldOpenAll(), 'tA'));
  assert.equal(result.layers[0][0].folded, true);
  assert.equal(result.unfiled, null);
});

test('should bucket by year oldest first and keep undated rows apart when building the timeline', () => {
  const t = timeline(sample());
  assert.deepEqual(t.buckets.map((b) => [b.year, ids(b.rows)]), [[2017, ['a', 'b']], [2022, ['d']]]);
  assert.deepEqual(ids(t.undated), ['c']);
});

test('should link citing nodes to cited nodes once in the timeline', () => {
  const d = sample();
  d.citations.push(['w-d', 'w-b'], ['w-b', 'w-b'], ['w-zz', 'w-b']);
  assert.deepEqual(timeline(d).links, [{ from: 'd', to: 'b' }, { from: 'b', to: 'a' }]);
});

test('should return an empty timeline when the list is empty', () => {
  reset();
  assert.deepEqual(timeline(detail([])), { buckets: [], undated: [], links: [] });
});

test('should list unread works whose prerequisites are read in reading order when computing next up', () => {
  reset();
  const d = detail([work('a', 'A', 2000), work('b', 'B', 2001), work('c', 'C', 2002)], {
    edges: [edge('a', 'b'), edge('b', 'c')], states: { a: 'read' },
  });
  const result = nextUp(d);
  assert.deepEqual(ids(result.items.map((i) => i.row)), ['b']);
  assert.equal(result.items[0].unlocks, 1);
  assert.equal(result.empty, null);
});

test('should explain what blocks the first unread work when nothing is ready', () => {
  reset();
  const d = detail([work('a', 'A', 2000), work('b', 'B', 2001)], { edges: [edge('a', 'b'), edge('b', 'a')], states: {} });
  const result = nextUp(d);
  assert.equal(result.empty, 'blocked');
  assert.ok(result.blocked.blockedBy.length >= 1);
});

test('should explain a blocked topic prerequisite when the first work waits on a reading work', () => {
  reset();
  const d = detail([work('a', 'A', 2000), work('b', 'B', 2001)], { edges: [edge('a', 'b')], states: { a: 'reading' } });
  const result = nextUp(d);
  assert.equal(result.empty, 'blocked');
  assert.equal(result.blocked.row.id, 'b');
  assert.deepEqual(ids(result.blocked.blockedBy), ['a']);
});

test('should report no works or all started in the next up empty state', () => {
  reset();
  assert.equal(nextUp(detail([])).empty, 'no_works');
  assert.equal(nextUp(detail([topic('t', 'T'), claim('c', 'C')])).empty, 'no_works');
  const d = detail([work('a', 'A', 2000)], { states: { a: 'read' } });
  assert.equal(nextUp(d).empty, 'all_started');
});

test('should count statuses overall and per topic including subtopics when building the progress strip', () => {
  const strip = progressStrip(sample());
  assert.deepEqual(strip.total, { unread: 2, reading: 1, read: 1 });
  assert.deepEqual(strip.topics.map((t) => [t.id, t.counts]), [
    ['tA', { unread: 1, reading: 1, read: 1 }],
    ['tB', { unread: 1, reading: 1, read: 0 }],
  ]);
  assert.deepEqual(strip.unfiled, { unread: 1, reading: 0, read: 0 });
  assert.equal(countsLabel(strip.total), '1 read · 1 reading · 2 unread');
});

test('should not count claims when building the progress strip', () => {
  reset();
  const d = detail([claim('c', 'C'), work('p', 'P', 2000)]);
  assert.deepEqual(progressStrip(d).total, { unread: 1, reading: 0, read: 0 });
});

test('should survive subtopic cycles when counting progress', () => {
  reset();
  const d = detail([topic('a', 'A'), topic('b', 'B'), work('w', 'W', 2000)], {
    edges: [edge('a', 'b', 'subtopic'), edge('b', 'a', 'subtopic'), edge('b', 'w', 'covers')],
  });
  assert.deepEqual(progressStrip(d).topics.map((t) => t.counts.unread), [1, 1]);
});

const layerIds = (model) => model.layers.map((layer) => ids(layer));

test('should layer by longest prerequisite path when building the graph', () => {
  reset();
  const d = detail([work('a', 'A', 2000), work('b', 'B', 2001), work('c', 'C', 2002), work('d', 'D', 2003)],
    { edges: [edge('a', 'b'), edge('b', 'c'), edge('a', 'c')] });
  assert.deepEqual(layerIds(graphModel(d)), [['a', 'd'], ['b'], ['c']]);
});

test('should put cited works before citing works when building the graph', () => {
  reset();
  const d = detail([work('a', 'A', 2000), work('b', 'B', 2001), work('c', 'C', 2002)], { citations: [['w-c', 'w-b'], ['w-b', 'w-a']] });
  const model = graphModel(d);
  assert.deepEqual(layerIds(model), [['a'], ['b'], ['c']]);
  assert.deepEqual(model.links, [{ from: 'a', to: 'b', kind: 'citation' }, { from: 'b', to: 'c', kind: 'citation' }]);
});

test('should keep one link when a prerequisite and a citation join the same pair', () => {
  reset();
  const d = detail([work('a', 'A', 2000), work('b', 'B', 2001)], { edges: [edge('a', 'b')], citations: [['w-b', 'w-a']] });
  assert.deepEqual(graphModel(d).links, [{ from: 'a', to: 'b', kind: 'prerequisite' }]);
});

test('should break a citation cycle deterministically when building the graph', () => {
  reset();
  const d = detail([work('a', 'A', 2000), work('b', 'B', 2001)], { citations: [['w-a', 'w-b'], ['w-b', 'w-a']] });
  const model = graphModel(d);
  assert.deepEqual(layerIds(model), [['a'], ['b']]);
  assert.equal(model.links.length, 2);
  assert.deepEqual(graphModel(d), model);
});

test('should let a prerequisite win when it conflicts with a citation in the graph', () => {
  reset();
  const d = detail([work('a', 'A', 2000), work('b', 'B', 2001)], { edges: [edge('b', 'a')], citations: [['w-b', 'w-a']] });
  assert.deepEqual(layerIds(graphModel(d)), [['b'], ['a']]);
});

test('should leave no layer empty when a topic-expanded prerequisite closes a cycle', () => {
  reset();
  const d = detail([topic('T', 'T'), topic('U', 'U'), work('a', 'A', 2000), work('b', 'B', 2001)],
    { edges: [edge('a', 'T'), edge('b', 'U'), edge('T', 'b', 'covers'), edge('U', 'a', 'covers')] });
  const model = graphModel(d);
  assert.ok(model.layers.every((layer) => layer.length > 0));
  assert.deepEqual(layerIds(model), [['a'], ['b']]);
  assert.equal(model.links.length, 2);
  assert.deepEqual(graphModel(d), model);
});

test('should expand a topic prerequisite to its works and list topics when building the graph', () => {
  reset();
  const d = detail([topic('t', 'Basics'), work('a', 'A', 2000), work('b', 'B', 2001)],
    { edges: [edge('t', 'a', 'covers'), edge('t', 'b')] });
  const model = graphModel(d);
  assert.deepEqual(model.links, [{ from: 'a', to: 'b', kind: 'prerequisite' }]);
  assert.deepEqual(model.topics, [{ id: 't', label: 'Basics', rowIds: ['a'] }]);
});

test('should place claims in the first layer when building the graph', () => {
  reset();
  const d = detail([claim('q', 'A claim'), work('a', 'A', 2000), work('b', 'B', 2001)]);
  assert.deepEqual(layerIds(graphModel(d)), [['q', 'a', 'b']]);
});

test('should return no layers when the list is empty in the graph', () => {
  assert.deepEqual(graphModel(detail([])), { layers: [], links: [], topics: [] });
  assert.deepEqual(graphPlacements(graphModel(detail([]))).placements, []);
});

test('should place layers left to right and rows top down when laying out the graph', () => {
  reset();
  const d = detail([work('a', 'A', 2000), work('b', 'B', 2001), work('c', 'C', 2002)], { edges: [edge('a', 'b')] });
  const { placements, width, height } = graphPlacements(graphModel(d));
  const at = Object.fromEntries(placements.map((place) => [place.id, place]));
  assert.ok(at.b.x > at.a.x);
  assert.equal(at.a.x, at.c.x);
  assert.ok(at.c.y > at.a.y);
  assert.ok(width > at.b.x && height > at.c.y);
});

test('should turn the server list into a model with string ids, statuses and works when reading a list', () => {
  const server = {
    list: { id: 7, name: 'Basics', description: null, created_at: '', updated_at: '', archived_at: null, node_count: 3, status_counts: { unread: 1, reading: 0, read: 1 } },
    nodes: [
      { id: 11, kind: 'work', work: { id: 101, title: 'A', year: 2000, kind: null, venue: null, authors: [], author_count: 0, cited_by_count: null, in_library: true, mark: null, tags: [] }, label: null, note: 'why', ordinal: 0, added_at: '2026-01-01T00:00:00.000Z', reading_state: { status: 'read', updated_at: '' } },
      { id: 12, kind: 'topic', work: null, label: 'T', note: null, ordinal: 1, added_at: null, reading_state: null },
      { id: 13, kind: 'work', work: { id: 102, title: 'B', year: null, kind: null, venue: null, authors: [], author_count: 0, cited_by_count: null, in_library: false, mark: null, tags: [] }, label: null, note: null, ordinal: 2, added_at: null, reading_state: null },
    ],
    edges: [{ from: 12, to: 13, kind: 'covers' }],
    citations: [[102, 101]],
  };
  const m = listModel(server);
  assert.equal(m.name, 'Basics');
  assert.deepEqual(m.nodes.map((n) => [n.id, n.kind, n.workId, n.status, n.position]), [['11', 'work', '101', 'read', 0], ['12', 'topic', null, 'unread', 1], ['13', 'work', '102', 'unread', 2]]);
  assert.equal(m.nodes[1].addedAt, '');
  assert.deepEqual(m.edges, [{ from: '12', to: '13', kind: 'covers' }]);
  assert.deepEqual(m.citations, [['102', '101']]);
  assert.deepEqual(itemRows(m).map((row) => [row.id, row.ordinal, row.topics]), [['11', 1, []], ['13', 2, ['T']]]);
});
