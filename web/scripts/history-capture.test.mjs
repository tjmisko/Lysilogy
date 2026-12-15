import assert from 'node:assert/strict';
import test from 'node:test';
import { HistoryQueue } from '../src/lib/history.ts';
import { HistoryRecorder, clipText } from '../src/lib/historyCapture.ts';

function setup() {
  const clock = { t: Date.UTC(2026, 9, 25, 12, 0, 0) };
  let sessions = 0;
  const queue = new HistoryQueue({
    now: () => clock.t,
    storage: null,
    newSessionId: () => `s${++sessions}`,
    send: async () => {},
    beacon: () => true,
  });
  const recorder = new HistoryRecorder({ queue, now: () => clock.t });
  const advance = (ms) => { clock.t += ms; };
  const kinds = () => queue.snapshot().map((event) => event.kind);
  return { queue, recorder, advance, kinds };
}

test('should record paper_opened then paper_left with dwell when a copy is opened and left', () => {
  const { recorder, queue, advance } = setup();
  recorder.openCopy(1, 'abstract');
  advance(30_000);
  recorder.leaveCopy();
  const [opened, left] = queue.snapshot();
  assert.equal(opened.kind, 'paper_opened');
  assert.equal(opened.copy, 1);
  assert.equal(left.kind, 'paper_left');
  assert.equal(left.dwell_ms, 30_000);
});

test('should not count idle time past a minute when the reader stops interacting', () => {
  const { recorder, queue, advance } = setup();
  recorder.openCopy(1, 'pdf');
  advance(10 * 60_000);
  recorder.leaveCopy();
  assert.equal(queue.snapshot()[1].dwell_ms, 60_000);
});

test('should record page_reached once per page with the page number when a page is reported again', () => {
  const { recorder, queue } = setup();
  recorder.openCopy(1, 'pdf');
  for (const page of [3, 3, 4, 3]) recorder.pageReached(page);
  const pages = queue.snapshot().filter((event) => event.kind === 'page_reached');
  assert.deepEqual(pages.map((event) => event.page), [3, 4]);
  assert.ok(pages.every((event) => event.copy === 1));
});

test('should record page_reached again when the copy is reopened', () => {
  const { recorder, kinds } = setup();
  recorder.openCopy(1, 'pdf');
  recorder.pageReached(3);
  recorder.leaveCopy();
  recorder.openCopy(1, 'pdf');
  recorder.pageReached(3);
  assert.equal(kinds().filter((kind) => kind === 'page_reached').length, 2);
});

test('should ignore pages that are not positive integers when reporting a page', () => {
  const { recorder, kinds } = setup();
  recorder.openCopy(1, 'pdf');
  for (const page of [0, -1, 1.5, Number.NaN]) recorder.pageReached(page);
  assert.equal(kinds().includes('page_reached'), false);
});

test('should report nothing when no copy is open', () => {
  const { recorder, queue } = setup();
  recorder.pageReached(2);
  recorder.setView('pdf');
  recorder.leaveCopy();
  assert.equal(queue.pending, 0);
});

test('should record view_changed once per change and not for the same view', () => {
  const { recorder, queue } = setup();
  recorder.openCopy(1, 'abstract');
  recorder.setView('abstract');
  recorder.setView('pdf');
  recorder.setView('pdf');
  recorder.setView('graph');
  const changes = queue.snapshot().filter((event) => event.kind === 'view_changed');
  assert.deepEqual(changes.map((event) => event.payload), [{ view: 'pdf', from: 'abstract' }, { view: 'graph', from: 'pdf' }]);
});

test('should note the view instead of opening a second visit when the same copy opens again', () => {
  const { recorder, kinds } = setup();
  recorder.openCopy(1, 'abstract');
  recorder.openCopy(1, 'overview');
  assert.deepEqual(kinds(), ['paper_opened', 'view_changed']);
});

test('should record paper_left then paper_opened when another copy opens', () => {
  const { recorder, kinds } = setup();
  recorder.openCopy(1, 'pdf');
  recorder.openCopy(2, 'pdf');
  assert.deepEqual(kinds(), ['paper_opened', 'paper_left', 'paper_opened']);
});

test('should not open a visit when the copy is null, zero, negative or fractional', () => {
  const { recorder, queue } = setup();
  for (const copy of [null, 0, -3, 1.5, Number.NaN]) recorder.openCopy(copy, 'pdf');
  assert.equal(queue.pending, 0);
});

test('should end the open visit when a null copy is opened', () => {
  const { recorder, kinds } = setup();
  recorder.openCopy(1, 'pdf');
  recorder.openCopy(null, 'pdf');
  assert.deepEqual(kinds(), ['paper_opened', 'paper_left']);
});

test('should carry the work on every event of the visit when the copy is identified', () => {
  const { recorder, queue } = setup();
  recorder.openCopy(1, 'pdf', 11);
  recorder.pageReached(2);
  recorder.record({ kind: 'search_run', payload: { query: 'x' } });
  recorder.leaveCopy();
  assert.ok(queue.snapshot().every((event) => event.copy === 1 && event.work === 11));
});

test('should leave the work out when the copy has none', () => {
  const { recorder, queue } = setup();
  recorder.openCopy(1, 'pdf', null);
  assert.equal('work' in queue.snapshot()[0], false);
});

test('should not leak a work onto the next copy when it has none', () => {
  const { recorder, queue } = setup();
  recorder.openCopy(1, 'pdf', 11);
  recorder.openCopy(2, 'pdf');
  assert.equal(queue.snapshot().at(-1).work, undefined);
});

test('should record work_inspected only when the panel stayed open two seconds', () => {
  const { recorder, queue, advance } = setup();
  const quick = recorder.beginInspection(21);
  advance(1_999);
  assert.equal(quick(), false);
  const slow = recorder.beginInspection(22);
  advance(2_000);
  assert.equal(slow(), true);
  assert.equal(slow(), false);
  const inspected = queue.snapshot().filter((event) => event.kind === 'work_inspected');
  assert.equal(inspected.length, 1);
  assert.equal(inspected[0].work, 22);
  assert.equal(inspected[0].dwell_ms, 2_000);
});

test('should name the inspected work, not the open copy\'s work, when a graph panel closes', () => {
  const { recorder, queue, advance } = setup();
  recorder.openCopy(1, 'graph', 11);
  const finish = recorder.beginInspection(22);
  advance(3_000);
  finish();
  const inspected = queue.snapshot().find((event) => event.kind === 'work_inspected');
  assert.equal(inspected.work, 22);
  assert.equal(inspected.copy, 1);
});

test('should fill in the open copy when recording a generic event, unless the draft names one', () => {
  const { recorder, queue } = setup();
  recorder.openCopy(1, 'pdf');
  recorder.record({ kind: 'search_run', payload: { query: 'x' } });
  recorder.record({ kind: 'question_asked', copy: 9 });
  const [, search, question] = queue.snapshot();
  assert.equal(search.copy, 1);
  assert.equal(question.copy, 9);
});

test('should record events without a copy when no copy is open', () => {
  const { recorder, queue } = setup();
  recorder.record({ kind: 'graph_opened', work: 5 });
  assert.equal(queue.snapshot()[0].copy, undefined);
});

test('should stop counting dwell while the tab is hidden', () => {
  const { recorder, queue, advance } = setup();
  recorder.openCopy(1, 'pdf');
  advance(10_000);
  recorder.setVisible(false);
  advance(30_000);
  recorder.setVisible(true);
  recorder.input();
  advance(5_000);
  recorder.leaveCopy();
  assert.equal(queue.snapshot().at(-1).dwell_ms, 15_000);
});

test('should clip long text by code points without splitting a character', () => {
  assert.equal(clipText('abc', 5), 'abc');
  assert.equal(clipText('😀😀😀', 2), '😀😀…');
  assert.equal(Array.from(clipText('x'.repeat(2000))).length, 501);
  assert.equal(clipText(''), '');
});
