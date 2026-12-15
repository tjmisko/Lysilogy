import assert from 'node:assert/strict';
import test from 'node:test';
import {
  ARGUMENT_COMMANDS, exactListName, listRouteHash, parseListCommand, parseListRoute, resolveListName,
} from '../src/lib/listRoute.ts';
import {
  describeEdge, manualOrder, moveRelative, moveSelection, nextReadingStatus, orderAfterRestore, sameOrder,
  listErrorMessage, selectionAfterRemoval, stepAmongRows, stepSequence, topicChange,
} from '../src/lib/listKeys.ts';
import {
  GROUP_PREFIX, INITIAL_VIEW_STATE, foldKeyAt, foldKeys, groupCursorId, groupKeyOf, nodeIdOf, reorderBlockReason,
  sequenceModel, viewOrder,
} from '../src/lib/listViewModel.ts';
import { fuzzyScore, rankByName } from '../src/lib/listSearch.ts';
import { edge as listEdge, model, reset, topic, work } from './list-fixture.mjs';

// ---- routes -------------------------------------------------------------------------------

test('should parse the list routes when the hash names them', () => {
  assert.deepEqual(parseListRoute('#lists'), { kind: 'lists' });
  assert.deepEqual(parseListRoute('#list=123&view=3'), { kind: 'list', list: 123, view: 3 });
  assert.deepEqual(parseListRoute('list=7'), { kind: 'list', list: 7, view: 1 });
});

test('should open Sequence when the view is missing or out of range', () => {
  for (const hash of ['#list=1', '#list=1&view=0', '#list=1&view=6', '#list=1&view=8', '#list=1&view=x', '#list=1&view=2.5', '#list=1&view=']) {
    assert.equal(parseListRoute(hash).view, 1, hash);
  }
});

test('should return no route when the hash is home, history, a copy, empty, or names no valid list id', () => {
  for (const hash of ['', '#', '#home', '#history', '#copy=3', '#list=', '#list=%20', '#listsx', '#list=p1', '#list=0', '#list=-4', '#list=1.5', '#list=1e3', `#list=${'9'.repeat(17)}`]) {
    assert.equal(parseListRoute(hash), null, hash);
  }
});

test('should round trip a route through its hash', () => {
  const route = { kind: 'list', list: 42, view: 5 };
  assert.deepEqual(parseListRoute(listRouteHash(route)), route);
  assert.equal(listRouteHash({ kind: 'lists' }), '#lists');
});

// ---- commands -----------------------------------------------------------------------------

test('should keep the case of the argument when parsing list commands', () => {
  assert.deepEqual(parseListCommand('list RLHF Basics'), { kind: 'list', name: 'RLHF Basics' });
  assert.deepEqual(parseListCommand('  LIST-NEW   Café  reading '), { kind: 'list-new', name: 'Café  reading' });
  assert.deepEqual(parseListCommand('delete-list RLHF basics'), { kind: 'delete-list', name: 'RLHF basics' });
});

test('should parse the argument-free commands when given no argument', () => {
  assert.deepEqual(parseListCommand('lists'), { kind: 'lists' });
  assert.deepEqual(parseListCommand('read'), { kind: 'read-status', status: 'read' });
  assert.deepEqual(parseListCommand('Reading'), { kind: 'read-status', status: 'reading' });
  assert.deepEqual(parseListCommand('unread'), { kind: 'read-status', status: 'unread' });
});

test('should report an error when a command misses or gets an argument', () => {
  for (const raw of ['list', 'list-new   ', 'delete-list', 'lists now', 'read it', 'order', 'order sideways', 'order foundational-first']) {
    assert.equal(parseListCommand(raw)?.kind, 'error', raw);
  }
});

test('should reject over-long names and count characters not code units', () => {
  assert.equal(parseListCommand(`list-new ${'x'.repeat(121)}`).kind, 'error');
  assert.equal(parseListCommand(`list-new ${'x'.repeat(120)}`).kind, 'list-new');
  assert.equal(parseListCommand(`list-new ${'📚'.repeat(120)}`).kind, 'list-new');
  assert.equal(parseListCommand(`list ${'x'.repeat(500)}`).kind, 'list', 'a lookup is not limited');
});

test('should return null when the command is not a list command', () => {
  for (const raw of ['', '   ', 'generate rlhf', 'home', 'help', 'listing', 'history', 'verify']) assert.equal(parseListCommand(raw), null, raw);
});

test('should take the two order strategies the server knows when parsing :order', () => {
  assert.deepEqual(parseListCommand('order topological'), { kind: 'order', strategy: 'topological' });
  assert.deepEqual(parseListCommand('order YEAR'), { kind: 'order', strategy: 'year' });
  assert.equal(parseListCommand('order __proto__').kind, 'error');
});

test('should name every argument command so the menu runs them as typed', () => {
  for (const name of ARGUMENT_COMMANDS) assert.notEqual(parseListCommand(`${name} x`), null, name);
});

test('should resolve a name by id, exact name, or unique prefix when looking up a list', () => {
  const lists = [
    { id: 1, name: 'RLHF basics' },
    { id: 2, name: 'RLHF basics, advanced' },
    { id: 3, name: 'Optimal transport' },
  ];
  assert.equal(resolveListName(lists, '3').list.name, 'Optimal transport');
  assert.equal(resolveListName(lists, 'rlhf BASICS').list.id, 1);
  assert.equal(resolveListName(lists, 'opt').list.id, 3);
  assert.equal(resolveListName(lists, 'rlhf').kind, 'ambiguous');
  assert.equal(resolveListName(lists, 'rlhf').matches.length, 2);
  assert.equal(resolveListName(lists, 'quantum').kind, 'missing');
  assert.equal(resolveListName(lists, '   ').kind, 'missing');
  assert.equal(resolveListName([], 'a').kind, 'missing');
});

test('should delete only an exact name match when resolving :delete-list', () => {
  const lists = [{ id: 1, name: 'RLHF basics' }, { id: 2, name: 'RLHF advanced' }, { id: 3, name: 'Optimal transport' }, { id: 4, name: 'Twin' }, { id: 5, name: 'Twin' }];
  assert.equal(exactListName(lists, ' RLHF basics ').list.id, 1);
  assert.equal(exactListName(lists, 'opt').kind, 'missing', 'no prefix match');
  assert.equal(exactListName(lists, 'rlhf basics').kind, 'missing', 'no case folding');
  assert.equal(exactListName(lists, '3').kind, 'missing', 'no id match');
  assert.equal(exactListName(lists, '').kind, 'missing');
  assert.deepEqual(exactListName(lists, 'Twin').matches.map((list) => list.id), [4, 5]);
});

// ---- key sequences ------------------------------------------------------------------------

test('should complete a sequence when the second key matches', () => {
  assert.deepEqual(stepSequence('g', 'g'), { action: 'top', pending: '', consumed: true });
  assert.deepEqual(stepSequence('d', 'd'), { action: 'cut', pending: '', consumed: true });
  assert.equal(stepSequence('z', 'o').action, 'fold-open');
  assert.equal(stepSequence('z', 'c').action, 'fold-close');
  assert.equal(stepSequence('z', 'a').action, 'fold-toggle');
  assert.equal(stepSequence('z', 'R').action, 'fold-open-all');
  assert.equal(stepSequence('z', 'M').action, 'fold-close-all');
  assert.equal(stepSequence('z', 'g').action, 'group-toggle');
});

test('should wait for a second key when a prefix is typed', () => {
  for (const key of ['g', 'd', 'z']) assert.deepEqual(stepSequence('', key), { action: null, pending: key, consumed: true });
});

test('should cancel and swallow the key when the second key completes nothing', () => {
  assert.deepEqual(stepSequence('d', 'x'), { action: null, pending: '', consumed: true });
  assert.deepEqual(stepSequence('z', 'z'), { action: null, pending: '', consumed: true });
  assert.deepEqual(stepSequence('g', 'j'), { action: null, pending: '', consumed: true });
});

test('should leave single keys alone when no sequence is pending', () => {
  for (const key of ['j', 'x', 'p', 'P', 'J', 'u', 'G', 'D', '1']) {
    assert.deepEqual(stepSequence('', key), { action: null, pending: '', consumed: false }, key);
  }
});

test('should not match inherited object keys when stepping a sequence', () => {
  assert.equal(stepSequence('_', '_proto__').action, null);
  assert.equal(stepSequence('constructor', 'x').action, null);
});

// ---- status -------------------------------------------------------------------------------

test('should cycle unread to reading to read and back when pressing r', () => {
  assert.equal(nextReadingStatus('unread'), 'reading');
  assert.equal(nextReadingStatus('reading'), 'read');
  assert.equal(nextReadingStatus('read'), 'unread');
  assert.equal(nextReadingStatus('bogus'), 'reading');
});

// ---- reorder ------------------------------------------------------------------------------

test('should move a row before or after its target when putting', () => {
  const order = ['a', 'b', 'c', 'd'];
  assert.deepEqual(moveRelative(order, 'a', 'c', 'after'), ['b', 'c', 'a', 'd']);
  assert.deepEqual(moveRelative(order, 'a', 'c', 'before'), ['b', 'a', 'c', 'd']);
  assert.deepEqual(moveRelative(order, 'd', 'a', 'before'), ['d', 'a', 'b', 'c']);
  assert.deepEqual(moveRelative(order, 'a', 'd', 'after'), ['b', 'c', 'd', 'a']);
});

test('should change nothing when the put is degenerate', () => {
  const order = ['a', 'b', 'c'];
  assert.deepEqual(moveRelative(order, 'a', 'a', 'after'), order);
  assert.deepEqual(moveRelative(order, 'z', 'a', 'after'), order);
  assert.deepEqual(moveRelative(order, 'a', 'z', 'before'), order);
  assert.deepEqual(moveRelative([], 'a', 'b', 'before'), []);
});

test('should not mutate the given order when moving', () => {
  const order = Object.freeze(['a', 'b', 'c']);
  assert.deepEqual(moveRelative(order, 'c', 'a', 'before'), ['c', 'a', 'b']);
  assert.deepEqual(order, ['a', 'b', 'c']);
});

test('should step among the visible rows when topics sit between them', () => {
  const order = ['t1', 'a', 't2', 'b', 'c'];
  const rows = ['a', 'b', 'c'];
  assert.deepEqual(stepAmongRows(order, rows, 'a', 1), ['t1', 't2', 'b', 'a', 'c']);
  assert.deepEqual(stepAmongRows(order, rows, 'c', -1), ['t1', 'a', 't2', 'c', 'b']);
});

test('should change nothing when J or K steps past either end', () => {
  const order = ['a', 'b'];
  assert.deepEqual(stepAmongRows(order, ['a', 'b'], 'a', -1), order);
  assert.deepEqual(stepAmongRows(order, ['a', 'b'], 'b', 1), order);
  assert.deepEqual(stepAmongRows(order, ['a', 'b'], 'zz', 1), order);
  assert.deepEqual(stepAmongRows(order, [], 'a', 1), order);
});

test('should compare orders by value when checking whether a move did anything', () => {
  assert.equal(sameOrder(['a', 'b'], ['a', 'b']), true);
  assert.equal(sameOrder(['a', 'b'], ['b', 'a']), false);
  assert.equal(sameOrder(['a'], ['a', 'b']), false);
  assert.equal(sameOrder([], []), true);
});

test('should sort nodes by position then id when building the manual order', () => {
  const nodes = [
    { id: 'c', position: 20 }, { id: 'b', position: 10 }, { id: 'a', position: 10 }, { id: 'd', position: 0 },
  ];
  assert.deepEqual(manualOrder(nodes), ['d', 'a', 'b', 'c']);
  assert.deepEqual(manualOrder([]), []);
});

test('should put a restored node back at its old position when undoing a removal', () => {
  const others = [{ id: 'a', position: 0 }, { id: 'c', position: 20 }, { id: 'd', position: 30 }];
  assert.deepEqual(orderAfterRestore(others, 10, 'n'), ['a', 'n', 'c', 'd']);
  assert.deepEqual(orderAfterRestore(others, 99, 'n'), ['a', 'c', 'd', 'n']);
  assert.deepEqual(orderAfterRestore(others, -1, 'n'), ['n', 'a', 'c', 'd']);
  assert.deepEqual(orderAfterRestore([], 5, 'n'), ['n']);
});

test('should ignore the restored node when it already sits among the others', () => {
  const others = [{ id: 'a', position: 0 }, { id: 'n', position: 40 }, { id: 'c', position: 20 }];
  assert.deepEqual(orderAfterRestore(others, 10, 'n'), ['a', 'n', 'c']);
});

// ---- selection ----------------------------------------------------------------------------

test('should clamp the selection to the ends when moving', () => {
  const ids = ['a', 'b', 'c'];
  assert.equal(moveSelection(ids, 'a', -1), 'a');
  assert.equal(moveSelection(ids, 'c', 1), 'c');
  assert.equal(moveSelection(ids, 'a', 1), 'b');
  assert.equal(moveSelection(ids, 'a', 99), 'c');
  assert.equal(moveSelection(ids, 'b', -99), 'a');
});

test('should start at the matching end when nothing valid is selected', () => {
  assert.equal(moveSelection(['a', 'b'], null, 1), 'a');
  assert.equal(moveSelection(['a', 'b'], 'gone', 1), 'a');
  assert.equal(moveSelection(['a', 'b'], null, -1), 'b');
  assert.equal(moveSelection([], 'a', 1), null);
  assert.equal(moveSelection([3, 5, 8], 5, 1), 8, 'numeric ids work too');
});

test('should pick the neighbor when the selected row is removed', () => {
  assert.equal(selectionAfterRemoval(['a', 'b', 'c'], 'b'), 'c');
  assert.equal(selectionAfterRemoval(['a', 'b', 'c'], 'c'), 'b');
  assert.equal(selectionAfterRemoval(['a'], 'a'), null);
  assert.equal(selectionAfterRemoval(['a', 'b'], 'zz'), 'a');
  assert.equal(selectionAfterRemoval([], 'a'), null);
});

// ---- edges --------------------------------------------------------------------------------

test('should diff topic sets when assigning topics', () => {
  assert.deepEqual(topicChange(['a', 'b'], ['b', 'c']), { add: ['c'], remove: ['a'] });
  assert.deepEqual(topicChange([], ['a', 'a']), { add: ['a'], remove: [] });
  assert.deepEqual(topicChange(['a'], []), { add: [], remove: ['a'] });
  assert.deepEqual(topicChange(['a'], ['a']), { add: [], remove: [] });
});

test('should word each edge from the selected node when listing its edges', () => {
  const title = (id) => ({ x: 'Xavier', y: 'Yolo' }[id] ?? id);
  assert.equal(describeEdge({ from: 's', to: 'x', kind: 'prerequisite' }, 's', title), 'prerequisite of Xavier');
  assert.equal(describeEdge({ from: 'y', to: 's', kind: 'prerequisite' }, 's', title), 'needs Yolo first');
  assert.equal(describeEdge({ from: 'y', to: 's', kind: 'covers' }, 's', title), 'under topic Yolo');
  assert.equal(describeEdge({ from: 's', to: 'x', kind: 'covers' }, 's', title), 'covers Xavier');
  assert.equal(describeEdge({ from: 's', to: 'x', kind: 'subtopic' }, 's', title), 'has subtopic Xavier');
  assert.equal(describeEdge({ from: 'y', to: 's', kind: 'subtopic' }, 's', title), 'subtopic of Yolo');
});

// ---- search -------------------------------------------------------------------------------

test('should match letters in order when fuzzy scoring', () => {
  assert.notEqual(fuzzyScore('rlhf', 'RLHF basics'), null);
  assert.equal(fuzzyScore('zq', 'RLHF basics'), null);
  assert.equal(fuzzyScore('', 'anything'), 0);
  assert.equal(fuzzyScore('  ', 'anything'), 0);
  assert.ok(fuzzyScore('rl', 'RL basics') > fuzzyScore('rl', 'Optimal transport and ranking learning'));
});

test('should rank by score and keep the given order when the query is blank', () => {
  const items = [{ name: 'Optimal transport' }, { name: 'RLHF basics' }, { name: 'Reward learning' }];
  assert.deepEqual(rankByName(items, '  ').map((item) => item.name), items.map((item) => item.name));
  assert.equal(rankByName(items, 'rlhf')[0].name, 'RLHF basics');
  assert.deepEqual(rankByName(items, 'zzz'), []);
  assert.deepEqual(rankByName([], 'a'), []);
});

test('should match unicode titles when fuzzy scoring', () => {
  assert.notEqual(fuzzyScore('café', 'Café au lait'), null);
  assert.notEqual(fuzzyScore('日本', '日本語の本'), null);
});

// ---- errors -------------------------------------------------------------------------------

test('should word the list error codes when the server refuses a change', () => {
  assert.equal(listErrorMessage({ code: 'item_exists', message: 'x' }), 'Already on this list.');
  assert.match(listErrorMessage({ code: 'list_exists', message: 'x' }), /exists/u);
  assert.match(listErrorMessage({ code: 'empty_name', message: 'x' }), /blank/u);
  assert.match(listErrorMessage({ code: 'order_mismatch', message: 'x' }), /reload/u);
});

test('should name the cycle by titles when an edge would close one', () => {
  const titles = { a: 'Alpha', b: 'Beta' };
  assert.equal(
    listErrorMessage({ code: 'edge_cycle', message: 'x', cycle: ['a', 'b'] }, (id) => titles[id] ?? id),
    'That would close a cycle: Alpha → Beta → Alpha.',
  );
  assert.equal(listErrorMessage({ code: 'edge_cycle', message: 'closes a cycle: 3 → 4', cycle: null }), 'closes a cycle: 3 → 4');
  assert.equal(listErrorMessage({ code: 'edge_cycle', message: 'x', cycle: [] }), 'x');
  assert.equal(listErrorMessage({ code: 'edge_cycle', message: 'x', cycle: [3, 4] }, (id) => `#${id}`), 'That would close a cycle: #3 → #4 → #3.');
});

test('should pass the server message through when the code is unknown or missing', () => {
  assert.equal(listErrorMessage({ code: 'weird', message: 'Boom.' }), 'Boom.');
  assert.equal(listErrorMessage({ code: null, message: 'Boom.' }), 'Boom.');
  assert.equal(listErrorMessage({ message: 'Boom.' }), 'Boom.');
});

// ---- view model ---------------------------------------------------------------------------

const detail = (nodes, edges = []) => model(nodes, { edges });
const sample = () => {
  reset();
  return detail(
    [topic('t1', 'Rewards'), work('a', 'Alpha', 2019), work('b', 'Beta', 2017), work('c', 'Gamma', 2021)],
    [listEdge('t1', 'a', 'covers'), listEdge('t1', 'b', 'covers')],
  );
};

test('should list rows in manual order when the Sequence is flat', () => {
  const model = sequenceModel(sample(), INITIAL_VIEW_STATE);
  assert.deepEqual(model.ids, ['a', 'b', 'c']);
  assert.equal(model.groups, null);
});

test('should put group headers among the cursor ids when the Sequence is grouped', () => {
  const model = sequenceModel(sample(), { ...INITIAL_VIEW_STATE, grouped: true });
  assert.deepEqual(model.ids, [groupCursorId('t1'), 'a', 'b', groupCursorId('unfiled'), 'c']);
});

test('should hide the rows of a folded group when the Sequence is grouped', () => {
  const model = sequenceModel(sample(), { ...INITIAL_VIEW_STATE, grouped: true, folded: new Set(['t1']) });
  assert.deepEqual(model.ids, [groupCursorId('t1'), groupCursorId('unfiled'), 'c']);
});

test('should apply the filter and sort when listing Sequence ids', () => {
  const byYear = sequenceModel(sample(), { ...INITIAL_VIEW_STATE, sort: 'year_asc' });
  assert.deepEqual(byYear.ids, ['b', 'a', 'c']);
  const filtered = sequenceModel(sample(), { ...INITIAL_VIEW_STATE, filter: 'gam' });
  assert.deepEqual(filtered.ids, ['c']);
  assert.deepEqual(sequenceModel(sample(), { ...INITIAL_VIEW_STATE, filter: 'zzz' }).ids, []);
});

test('should explain why reordering is blocked when the order is not manual', () => {
  assert.equal(reorderBlockReason(INITIAL_VIEW_STATE), null);
  assert.match(reorderBlockReason({ ...INITIAL_VIEW_STATE, sort: 'title' }), /manual/u);
  assert.match(reorderBlockReason({ ...INITIAL_VIEW_STATE, reverse: true }), /manual/u);
  assert.match(reorderBlockReason({ ...INITIAL_VIEW_STATE, filter: ' x ' }), /filter/u);
  assert.match(reorderBlockReason({ ...INITIAL_VIEW_STATE, grouped: true }), /zg/u);
  assert.equal(reorderBlockReason({ ...INITIAL_VIEW_STATE, filter: '   ' }), null);
});

test('should tell node ids from group cursors when resolving the selection', () => {
  assert.equal(nodeIdOf(null), null);
  assert.equal(nodeIdOf('a'), 'a');
  assert.equal(nodeIdOf(groupCursorId('t1')), 't1');
  assert.equal(nodeIdOf(groupCursorId('unfiled')), null);
  assert.equal(groupKeyOf('a'), null);
  assert.equal(groupKeyOf(`${GROUP_PREFIX}t1`), 't1');
  assert.equal(groupKeyOf(null), null);
});

test('should find the fold key of the group the cursor is in when folding', () => {
  const d = sample();
  const state = { ...INITIAL_VIEW_STATE, grouped: true };
  assert.equal(foldKeyAt(d, state, 1, 'a'), 't1');
  assert.equal(foldKeyAt(d, state, 1, 'c'), 'unfiled');
  assert.equal(foldKeyAt(d, state, 1, groupCursorId('t1')), 't1');
  assert.equal(foldKeyAt(d, INITIAL_VIEW_STATE, 1, 'a'), null);
  assert.equal(foldKeyAt(d, state, 1, null), null);
  assert.equal(foldKeyAt(d, state, 2, 't1'), 't1');
  assert.equal(foldKeyAt(d, state, 2, 'b'), 't1');
  assert.equal(foldKeyAt(d, state, 3, 'a'), null);
});

test('should list every fold key when closing all folds', () => {
  const d = sample();
  assert.deepEqual(foldKeys(d, { ...INITIAL_VIEW_STATE, folded: new Set(['t1']) }, 1), ['t1', 'unfiled']);
  assert.deepEqual(foldKeys(d, INITIAL_VIEW_STATE, 2), ['t1', 'unfiled']);
  assert.deepEqual(foldKeys(d, INITIAL_VIEW_STATE, 5), []);
});

test('should walk topics then their works when listing the Topics view', () => {
  assert.deepEqual(viewOrder(2, sample(), INITIAL_VIEW_STATE), ['t1', 'a', 'b', groupCursorId('unfiled'), 'c']);
  assert.deepEqual(viewOrder(2, sample(), { ...INITIAL_VIEW_STATE, folded: new Set(['t1']) }), ['t1', groupCursorId('unfiled'), 'c']);
});

test('should keep a work under two topics once when listing the Topics view', () => {
  reset();
  const d = detail(
    [topic('t1', 'One'), topic('t2', 'Two'), work('a', 'Alpha', 2019)],
    [listEdge('t1', 'a', 'covers'), listEdge('t2', 'a', 'covers')],
  );
  assert.deepEqual(viewOrder(2, d, INITIAL_VIEW_STATE), ['t1', 'a', 't2']);
});

test('should order the other views by year and readiness when listing ids', () => {
  assert.deepEqual(viewOrder(3, sample(), INITIAL_VIEW_STATE), ['b', 'a', 'c']);
  assert.deepEqual(viewOrder(4, sample(), INITIAL_VIEW_STATE), ['a', 'b', 'c']);
  assert.equal(viewOrder(5, sample(), INITIAL_VIEW_STATE).length, 3);
});

test('should list nothing when the list is empty', () => {
  const empty = detail([]);
  for (const view of [1, 2, 3, 4, 5]) assert.deepEqual(viewOrder(view, empty, INITIAL_VIEW_STATE), [], String(view));
  assert.deepEqual(sequenceModel(empty, { ...INITIAL_VIEW_STATE, grouped: true }).ids, [groupCursorId('unfiled')]);
});
