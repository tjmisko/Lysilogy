import { test } from 'node:test';
import assert from 'node:assert/strict';
import { copiesLabel, paperPaths } from '../src/lib/paperCopies.ts';

test('should show no copies label when a paper has a single path', () => {
  assert.equal(copiesLabel({ relative_path: 'a.pdf', duplicate_paths: [] }), null);
});

test('should show no copies label when an older backend omits duplicate paths', () => {
  assert.equal(copiesLabel({ relative_path: 'a.pdf' }), null);
});

test('should count the read copy with its duplicates when copies exist', () => {
  assert.equal(copiesLabel({ relative_path: 'a.pdf', duplicate_paths: ['b.pdf', 'lib-1/c.pdf'] }), '3 copies');
});

test('should list the read copy first when paths are shown', () => {
  assert.deepEqual(paperPaths({ relative_path: 'a.pdf', duplicate_paths: ['b.pdf'] }), ['a.pdf', 'b.pdf']);
});
