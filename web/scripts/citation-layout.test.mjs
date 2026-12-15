import assert from 'node:assert/strict';
import test from 'node:test';
import { filterNodes, graphNodes, layoutByYear, nodeRadius, placeLabels, readingOrder } from '../src/lib/citationLayout.ts';

const card = (id, year, cited_by_count = 0, over = {}) => ({ id, title: `Work ${id}`, year, kind: 'article', venue: null, authors: [], author_count: 0, cited_by_count, in_library: false, mark: null, tags: [], hops: 1, ...over });
const SIZE = { width: 1000, height: 560 };

function neighbourhood() {
  return {
    start: card(1, 2010, 50),
    works: [card(2, 1990, 500), card(3, 2015, 5), card(4, 2000, 20), card(5, 2005, 1, { hops: 2 })],
    edges: [[1, 2], [3, 1], [1, 4], [4, 1], [4, 5]],
    truncated: false,
  };
}

test('should mark references, citing works, both and distant works relative to the start', () => {
  const roles = Object.fromEntries(graphNodes(neighbourhood()).map((node) => [node.id, node.role]));
  assert.deepEqual(roles, { 1: 'center', 2: 'reference', 3: 'citing', 4: 'both', 5: 'distant' });
});

test('should not list the start twice when the neighbourhood repeats it', () => {
  const data = neighbourhood();
  data.works.push(card(1, 2010));
  assert.equal(graphNodes(data).filter((node) => node.id === 1).length, 1);
});

test('should keep the centre and the matching side when filtering', () => {
  const nodes = graphNodes(neighbourhood());
  assert.deepEqual(filterNodes(nodes, 'references').map((node) => node.id), [1, 2, 4]);
  assert.deepEqual(filterNodes(nodes, 'cited-by').map((node) => node.id), [1, 3, 4]);
  assert.equal(filterNodes(nodes, 'all').length, 5);
});

test('should drop works marked hidden but keep the centre when filtering', () => {
  const data = neighbourhood();
  data.start = card(1, 2010, 50, { mark: 'hidden' });
  data.works[0] = card(2, 1990, 500, { mark: 'hidden' });
  data.works[1] = card(3, 2015, 5, { mark: 'downplayed' });
  const nodes = graphNodes(data);
  assert.deepEqual(filterNodes(nodes, 'all').map((node) => node.id), [1, 3, 4, 5]);
  assert.deepEqual(filterNodes(nodes, 'references').map((node) => node.id), [1, 4]);
  assert.equal(nodes.find((node) => node.id === 3).mark, 'downplayed');
});

test('should order nodes by year, undated first, then by citations', () => {
  const nodes = graphNodes({ start: card(1, 2000, 1), works: [card(2, null, 9), card(3, 2000, 50), card(4, 1999)], edges: [], truncated: false });
  assert.deepEqual(readingOrder(nodes).map((node) => node.id), [2, 4, 3, 1]);
});

test('should bound the radius when citations are missing, zero or huge', () => {
  assert.equal(nodeRadius(null), 3);
  assert.equal(nodeRadius(0), 3);
  assert.equal(nodeRadius(-5), 3);
  assert.equal(nodeRadius(10_000_000), 11);
});

test('should place older works to the left with one equal column per year', () => {
  const layout = layoutByYear(graphNodes(neighbourhood()), SIZE);
  const x = (id) => layout.placements.get(id).x;
  assert.ok(x(2) < x(4) && x(4) < x(5) && x(5) < x(1) && x(1) < x(3));
  assert.ok(Math.abs((x(4) - x(2)) - (x(5) - x(4))) < 0.001);
});

test('should keep every node inside the canvas when one year holds hundreds of works', () => {
  const works = Array.from({ length: 400 }, (_, at) => card(at + 2, 2020, at));
  const layout = layoutByYear(graphNodes({ start: card(1, 2020), works, edges: [], truncated: false }), SIZE);
  for (const place of layout.placements.values()) assert.ok(place.y >= 0 && place.y <= SIZE.height, `${place.id} at ${place.y}`);
});

test('should put the centre on the middle line of its column', () => {
  const layout = layoutByYear(graphNodes({ start: card(1, 2020, 0), works: [card(2, 2020, 900)], edges: [], truncated: false }), SIZE);
  assert.ok(layout.placements.get(1).y < layout.placements.get(2).y);
});

test('should give undated works their own column and tick when some have no year', () => {
  const layout = layoutByYear(graphNodes({ start: card(1, 2020), works: [card(2, null)], edges: [], truncated: false }), SIZE);
  assert.equal(layout.ticks[0].year, null);
  assert.ok(layout.placements.get(2).x < layout.placements.get(1).x);
});

test('should centre a single year and tick it when every work shares that year', () => {
  const layout = layoutByYear(graphNodes({ start: card(1, 2020), works: [], edges: [], truncated: false }), SIZE);
  assert.deepEqual(layout.ticks.map((tick) => tick.year), [2020]);
  assert.ok(layout.placements.get(1).x > 400 && layout.placements.get(1).x < 600);
});

test('should drop a label when it would overlap one placed before it', () => {
  const nodes = graphNodes({ start: card(1, 2020), works: [card(2, 2020)], edges: [], truncated: false });
  const layout = { placements: new Map([[1, { id: 1, x: 100, y: 100, r: 3 }], [2, { id: 2, x: 101, y: 102, r: 3 }]]), ticks: [] };
  const labels = placeLabels(nodes.map((node) => ({ id: node.id, text: node.title })), layout, SIZE);
  assert.deepEqual(labels.map((label) => label.id), [1]);
});

test('should anchor a label to the left when it would run off the right edge', () => {
  const layout = { placements: new Map([[1, { id: 1, x: 990, y: 100, r: 3 }]]), ticks: [] };
  assert.equal(placeLabels([{ id: 1, text: 'A long enough title' }], layout, SIZE)[0].anchor, 'end');
});
