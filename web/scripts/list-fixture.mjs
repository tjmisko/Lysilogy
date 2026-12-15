// Builders for ListModel fixtures: string node ids, works `w-<id>`, statuses on the nodes.

let counter = 0;

export function reset() {
  counter = 0;
}

export function node(kind, id, over = {}) {
  counter += 1;
  return {
    id, kind, position: counter, workId: null, work: null, label: null, note: null,
    addedAt: `2026-01-${String(counter).padStart(2, '0')}T00:00:00Z`, status: 'unread', ...over,
  };
}

export const card = (id, title, year, over = {}) => ({
  id, title, year, kind: null, venue: null, authors: [{ id: 1, name: `Ann${id}son` }], author_count: 1,
  cited_by_count: 0, in_library: false, mark: null, tags: [], ...over,
});

export const work = (id, title, year, over = {}) => node('work', id, { workId: `w-${id}`, work: card(id, title, year), ...over });
export const topic = (id, label, over = {}) => node('topic', id, { label, ...over });
export const claim = (id, label, over = {}) => node('claim', id, { label, ...over });
export const edge = (from, to, kind = 'prerequisite') => ({ from, to, kind });

/** A model; `states` sets statuses and `held` marks works in the library, both by node id. */
export function model(nodes, { edges = [], citations = [], states = {}, held = [] } = {}) {
  return {
    name: 'L',
    nodes: nodes.map((entry) => ({
      ...entry,
      status: states[entry.id] ?? entry.status,
      work: entry.work === null ? null : { ...entry.work, in_library: held.includes(entry.id) },
    })),
    edges, citations,
  };
}

export const ids = (rows) => rows.map((row) => row.id);

/** Topics tA > tB, works a b c d; b and d cite, a is read and held, b is being read. */
export function sample() {
  reset();
  return model(
    [
      topic('tA', 'Alignment'), topic('tB', 'Reward models'),
      work('a', 'Attention Is All You Need', 2017), work('b', 'Deep RL from human preferences', 2017),
      work('c', 'Zebra paper', null), work('d', 'InstructGPT', 2022),
    ],
    {
      edges: [edge('tA', 'tB', 'subtopic'), edge('tA', 'a', 'covers'), edge('tB', 'b', 'covers'), edge('tB', 'd', 'covers')],
      citations: [['w-d', 'w-b'], ['w-b', 'w-a']],
      states: { a: 'read', b: 'reading' },
      held: ['a'],
    },
  );
}
