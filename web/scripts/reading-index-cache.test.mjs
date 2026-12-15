import assert from 'node:assert/strict';
import test from 'node:test';
import { createReadingIndexCache } from '../src/lib/readingIndexCache.ts';

const page = (number, text = 'Source text', first_word = 0) => {
  const words = text.split(/\s+/u).filter(Boolean);
  return { number, width: 612, height: 792, first_word, text, boxes: words.map((_, at) => [10 * at, 10, 10 * at + 8, 20]) };
};
function deferred() { let resolve, reject; const promise = new Promise((yes, no) => { resolve = yes; reject = no; }); return { promise, resolve, reject }; }

test('should share one load when two readers ask for the same copy at once', async () => {
  const gate = deferred(); let calls = 0;
  const cache = createReadingIndexCache({ loader: () => { calls++; return gate.promise; } });
  const first = cache.load(1);
  const second = cache.load(1);
  assert.equal(first, second);
  gate.resolve([page(1, 'Hello world')]);
  const index = await first;
  assert.equal(index.text, 'Hello world');
  assert.equal(cache.peek(1), index);
  assert.equal(await cache.load(1), index);
  assert.equal(calls, 1);
});

test('should keep a load running when the reader that asked for it goes away', async () => {
  const gate = deferred(); let aborted = false;
  const cache = createReadingIndexCache({ loader: (_, signal) => { signal.addEventListener('abort', () => { aborted = true; }); return gate.promise; } });
  void cache.load(2).then(() => null);
  gate.resolve([page(1)]);
  await cache.load(2);
  assert.equal(aborted, false);
});

test('should forget a failed load so the next request retries', async () => {
  let calls = 0;
  const cache = createReadingIndexCache({ loader: async () => { calls++; if (calls === 1) throw new Error('offline'); return [page(1, 'Back again')]; } });
  await assert.rejects(cache.load(3), /offline/);
  assert.equal(cache.peek(3), null);
  assert.equal((await cache.load(3)).text, 'Back again');
  assert.equal(calls, 2);
});

test('should evict the least recently used copy when the entry limit is reached', async () => {
  const cache = createReadingIndexCache({ maxEntries: 2, loader: async (copy) => [page(1, `copy ${copy}`)] });
  await cache.load(1); await cache.load(2);
  cache.peek(1);
  await cache.load(3);
  assert.notEqual(cache.peek(1), null);
  assert.equal(cache.peek(2), null);
  assert.notEqual(cache.peek(3), null);
});

test('should return an oversized index without caching it when it exceeds the byte budget', async () => {
  const cache = createReadingIndexCache({ maxBytes: 100, loader: async () => [page(1, 'far too many words for a tiny budget')] });
  const index = await cache.load(4);
  assert.equal(index.tokens.length, 8);
  assert.equal(cache.peek(4), null);
});

test('should free a hung load at the deadline and ignore its late answer', async () => {
  const gate = deferred(); let calls = 0;
  const cache = createReadingIndexCache({ timeoutMs: 5, loader: () => { calls++; return calls === 1 ? gate.promise : Promise.resolve([page(1, 'Fresh')]); } });
  await assert.rejects(cache.load(5), /timed out/);
  gate.resolve([page(1, 'Stale')]);
  assert.equal((await cache.load(5)).text, 'Fresh');
  await new Promise((resolve) => setTimeout(resolve, 5));
  assert.equal(cache.peek(5).text, 'Fresh');
});

test('should build an empty index when a copy has no pages', async () => {
  const cache = createReadingIndexCache({ loader: async () => [] });
  const index = await cache.load(6);
  assert.equal(index.text, '');
  assert.deepEqual(index.tokens, []);
});
