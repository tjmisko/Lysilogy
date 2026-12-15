import assert from 'node:assert/strict';
import test from 'node:test';
import { objectsApi, objectsInFlight, objectsPollDelay, objectsStatusLabel } from '../src/lib/objects.ts';
import { ApiError } from '../src/lib/api.ts';

const artifact = {
  schema_version: 1, paper_id: 'paper/id', reading_index_generation: '"generation-1"',
  objects: [{ kind: 'figure', id: 'fig-3', label: 'Figure 3', page: 1, text: 'A caption.',
    anchor: { page: 1, start: 3, end: 13 }, member_anchors: [], region: null,
    confidence: 'candidate', mentions: [] }],
};
const json = (body, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'Content-Type': 'application/json' } });

test('should request the encoded paper route at background priority when loading objects', async t => {
  const fixture = { state: { phase: 'pending', ahead: 2 }, artifact };
  const controller = new AbortController();
  t.mock.method(globalThis, 'fetch', async (path, init) => {
    assert.equal(path, '/api/papers/paper%2Fid/objects?priority=background');
    assert.equal(init.signal, controller.signal);
    assert.equal(init.headers.get('Accept'), 'application/json');
    return json(fixture);
  });
  assert.deepEqual(await objectsApi.get('paper/id', 'background', controller.signal), fixture);
});

test('should post an interactive request when the reader opens a paper', async t => {
  t.mock.method(globalThis, 'fetch', async (path, init) => {
    assert.equal(path, '/api/papers/p1/objects/derive?priority=interactive');
    assert.equal(init.method, 'POST');
    return json({ phase: 'running' });
  });
  assert.deepEqual(await objectsApi.derive('p1'), { phase: 'running' });
});

test('should read the status route when polling the graphics step', async t => {
  t.mock.method(globalThis, 'fetch', async path => {
    assert.equal(path, '/api/papers/p1/objects/status');
    return json({ phase: 'unavailable', message: 'mutool is not installed' });
  });
  assert.equal((await objectsApi.status('p1')).phase, 'unavailable');
});

test('should treat only pending and running as in flight when deciding to poll', () => {
  assert.equal(objectsInFlight({ phase: 'pending' }), true);
  assert.equal(objectsInFlight({ phase: 'running' }), true);
  for (const phase of ['idle', 'ready', 'failed', 'unavailable']) assert.equal(objectsInFlight({ phase }), false);
});

test('should preserve API failures when an object request fails', async t => {
  t.mock.method(globalThis, 'fetch', async () => json({ message: 'Paper was not found.' }, 404));
  await assert.rejects(objectsApi.get('unknown'), error => error instanceof ApiError && error.status === 404);
});

test('should back off to a steady six-second poll when graphics keep running', () => {
  assert.deepEqual([0, 1, 2, 3, 10].map(objectsPollDelay), [1500, 3000, 6000, 6000, 6000]);
});

test('should say nothing in the reader when graphics are ready or never requested', () => {
  assert.equal(objectsStatusLabel(null), null);
  assert.equal(objectsStatusLabel({ phase: 'ready' }), null);
  assert.equal(objectsStatusLabel({ phase: 'idle' }), null);
});

test('should name the queue position and the fallback when graphics are pending or unavailable', () => {
  assert.equal(objectsStatusLabel({ phase: 'pending', ahead: 2 }), 'Figure regions: queued (2 ahead)');
  assert.equal(objectsStatusLabel({ phase: 'pending', ahead: 0 }), 'Figure regions: queued');
  assert.equal(objectsStatusLabel({ phase: 'running' }), 'Figure regions: refining…');
  assert.equal(objectsStatusLabel({ phase: 'unavailable', message: 'mutool is not installed' }), 'Figure regions: text layout only');
  assert.equal(objectsStatusLabel({ phase: 'failed' }), 'Figure regions: text layout only');
});
