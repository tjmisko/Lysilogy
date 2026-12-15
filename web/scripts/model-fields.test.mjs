import assert from 'node:assert/strict';
import test from 'node:test';
import { fieldsPending, glanceOf, modelName, outlineOf, taskStatus, termsOf, unitOfEntry, unitsOf, unitsOnPage } from '../src/lib/modelFields.ts';

const anchor = (page) => ({ page, start_word: 1, end_word: 3, text: 'quoted words' });
const unit = (id, ordinal, page_start, page_end) => ({ id, kind: 'unit', ordinal, parent: null, level: null, number: null, title: `Unit ${id}`, summary: 'One. Two.', question: 'Why?', page_start, page_end, anchor: null });
const heading = (id, ordinal, parent, page) => ({ id, kind: 'outline', ordinal, parent, level: 1, number: String(ordinal + 1), title: `Heading ${id}`, summary: null, question: null, page_start: page, page_end: page, anchor: anchor(page) });
const run = (task, over = {}) => ({ id: 1, model: 'claude-sonnet-5-5', task, status: 'succeeded', failure: null, error: null, started_at: 't', finished_at: 't', cost: 0.1, admitted: 1, dropped: 0, batch: null, ...over });
const fields = (over = {}) => ({ copy: 1, work: 2, tasks: [{ task: 'structure', latest: null, shown: null }, { task: 'glance', latest: null, shown: null }, { task: 'glossary', latest: null, shown: null }], sections: null, glance: null, glossary: null, request: null, ...over });

test('should clamp unit pages to the paper and drop units outside it when building units', () => {
  const items = [unit(1, 0, 1, 3), unit(2, 1, 3, 40), unit(3, 2, 50, 60), heading(10, 0, 1, 2), heading(11, 1, 2, 4), heading(12, 2, null, 5)];
  const units = unitsOf(fields({ sections: { run: 9, model: 'm', items } }), 10);
  assert.deepEqual(units.map((item) => [item.id, item.first, item.last]), [[1, 1, 3], [2, 3, 10]]);
  assert.deepEqual(units[1].headings.map((item) => item.id), [11]);
  assert.deepEqual(unitsOnPage(units, 3).map((item) => item.id), [1, 2], 'a shared page belongs to both');
  assert.equal(unitOfEntry(units, items[5]), 1, 'an entry without a parent falls to the unit spanning its page');
  assert.equal(outlineOf(fields({ sections: { run: 9, model: 'm', items } })).length, 3);
  assert.deepEqual(unitsOf(null, 10), []);
  assert.deepEqual(unitsOf(fields({ sections: { run: 9, model: 'm', items: [unit(1, 0, 4, 2)] } }), 10), [], 'a backwards span is dropped');
});

test('should read each glance field once and keep the headline quote when the glance run has them', () => {
  const items = [
    { assertion: 1, field: 'thesis', value: 'It works.', anchor: null },
    { assertion: 2, field: 'paper_type', value: 'empirical', anchor: null },
    { assertion: 3, field: 'judgment', value: { depth: 'skim', reason: 'One idea.' }, anchor: null },
    { assertion: 4, field: 'headline_result', value: '3x faster.', anchor: anchor(4) },
    { assertion: 5, field: 'thesis', value: 'A second thesis.', anchor: null },
  ];
  const glance = glanceOf(fields({ glance: { run: 3, model: 'claude-sonnet-5-5', items } }));
  assert.equal(glance.thesis, 'It works.');
  assert.equal(glance.paperType, 'empirical');
  assert.deepEqual(glance.judgment, { depth: 'skim', reason: 'One idea.' });
  assert.equal(glance.headline.anchor.page, 4);
  assert.equal(glanceOf(fields()), null);
  assert.equal(glanceOf(fields({ glance: { run: 3, model: 'm', items: [] } })).headline, null, 'a dropped quote leaves no headline');
});

test('should list glossary terms and ignore other fields when reading the glossary', () => {
  const items = [
    { assertion: 1, field: 'glossary_term', value: { term: 'lasso', definition: 'A penalty.' }, anchor: anchor(2) },
    { assertion: 2, field: 'thesis', value: 'stray', anchor: null },
  ];
  assert.deepEqual(termsOf(fields({ glossary: { run: 4, model: 'm', items } })), [{ term: 'lasso', definition: 'A penalty.', anchor: anchor(2) }]);
  assert.deepEqual(termsOf(null), []);
});

test('should say why a task has nothing to show when its run is missing, waiting or failed', () => {
  const with_ = (latest) => fields({ tasks: [{ task: 'glance', latest, shown: null }] });
  assert.match(taskStatus(with_(null), 'glance'), /No model/);
  assert.match(taskStatus(with_(run('glance', { status: 'running', batch: 'msgbatch_1' })), 'glance'), /batch/);
  assert.match(taskStatus(with_(run('glance', { status: 'failed', failure: 'schema' })), 'glance'), /failed: its answer broke/);
  assert.match(taskStatus(with_(run('glance', { status: 'failed', failure: 'request' })), 'glance'), /request failed/);
  assert.equal(fieldsPending(with_(run('glance', { status: 'running' }))), true);
  assert.equal(fieldsPending(fields({ request: { state: 'running' } })), true);
  assert.equal(fieldsPending(fields({ request: { state: 'failed', error: 'over budget' } })), false);
  assert.equal(fieldsPending(null), false);
});

test('should name known models and pass unknown IDs through when labelling output', () => {
  assert.equal(modelName('claude-sonnet-5-5'), 'Claude Sonnet 5.5');
  assert.equal(modelName('some/new-model'), 'some/new-model');
});
