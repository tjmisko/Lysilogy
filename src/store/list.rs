//! Reading lists: an ordered subgraph of works, topics and claims, with typed edges
//! between its nodes and the reader's status for each work.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::browse::{ReadingState, WorkCard, reading_state, work_card};
use super::{Error, Record, Result, Store};
use crate::model::{ListEdgeKind, ListId, ListNodeId, ListNodeKind, ReadingStatus, Timestamp, WorkId, Year};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct StatusCounts {
    pub unread: u32,
    pub reading: u32,
    pub read: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ListSummary {
    pub id: ListId,
    pub name: String,
    pub description: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub archived_at: Option<Timestamp>,
    pub node_count: u32,
    /// Reading status of the list's works; a work with no status counts as unread.
    pub status_counts: StatusCounts,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ListNode {
    pub id: ListNodeId,
    pub kind: ListNodeKind,
    pub work: Option<WorkCard>,
    pub label: Option<String>,
    pub note: Option<String>,
    /// Position in the list, from 0.
    pub ordinal: u32,
    pub added_at: Option<Timestamp>,
    pub reading_state: Option<ReadingState>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ListEdge {
    pub from: ListNodeId,
    pub to: ListNodeId,
    pub kind: ListEdgeKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ListDetail {
    pub list: ListSummary,
    /// In list order.
    pub nodes: Vec<ListNode>,
    pub edges: Vec<ListEdge>,
    /// `[citing, cited]` pairs among the list's works.
    pub citations: Vec<(WorkId, WorkId)>,
}

/// A node to add: a work from the graph, or a labelled topic or claim.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum NewListNode {
    Work { work: WorkId, note: Option<String> },
    Topic { label: String, note: Option<String> },
    Claim { label: String, note: Option<String> },
}

/// Fields to change; an absent field is left alone, and `Some(None)` clears one.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ListPatch {
    pub name: Option<String>,
    pub description: Option<Option<String>>,
    pub archived: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ListNodePatch {
    pub label: Option<String>,
    pub note: Option<Option<String>>,
}

/// How to reorder a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderStrategy {
    /// Oldest work first; topics and claims after the works, in their current order.
    Year,
    /// Each node after its prerequisites, otherwise in the current order.
    Topological,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListOrder {
    /// Exactly the list's nodes, in the new order.
    Nodes(Vec<ListNodeId>),
    Strategy(OrderStrategy),
}

fn summary(db: &Connection, list: ListId) -> Result<ListSummary> {
    let found = db
        .prepare_cached(
            "SELECT name, description, created_at, COALESCE(updated_at, created_at), archived_at, \
             (SELECT COUNT(*) FROM list_node n WHERE n.list_id = list.id) FROM list WHERE id = ?1",
        )?
        .query_row([list], |row| {
            Ok(ListSummary {
                id: list,
                name: row.get(0)?,
                description: row.get(1)?,
                created_at: row.get(2)?,
                updated_at: row.get(3)?,
                archived_at: row.get(4)?,
                node_count: row.get(5)?,
                status_counts: StatusCounts::default(),
            })
        })
        .optional()?;
    let mut found = found.ok_or(Error::NotFound { record: Record::List, id: list.0 })?;
    let mut statement = db.prepare_cached(
        "SELECT COALESCE(r.status, 'unread'), COUNT(*) FROM list_node n \
         LEFT JOIN reading_state r ON r.work_id = n.work_id \
         WHERE n.list_id = ?1 AND n.work_id IS NOT NULL GROUP BY 1",
    )?;
    let rows =
        statement.query_map([list], |row| Ok((row.get::<_, ReadingStatus>(0)?, row.get::<_, u32>(1)?)))?;
    for row in rows {
        let (status, count) = row?;
        let counts = &mut found.status_counts;
        *match status {
            ReadingStatus::Unread => &mut counts.unread,
            ReadingStatus::Reading => &mut counts.reading,
            ReadingStatus::Read => &mut counts.read,
        } += count;
    }
    Ok(found)
}

fn touch(db: &Connection, list: ListId) -> Result<()> {
    let changed =
        db.execute("UPDATE list SET updated_at = ?2 WHERE id = ?1", params![list, Timestamp::now()])?;
    if changed == 0 {
        return Err(Error::NotFound { record: Record::List, id: list.0 });
    }
    Ok(())
}

fn node_ids(db: &Connection, list: ListId) -> Result<Vec<ListNodeId>> {
    let mut statement =
        db.prepare_cached("SELECT id FROM list_node WHERE list_id = ?1 ORDER BY ordinal, id")?;
    let rows = statement.query_map([list], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn edges(db: &Connection, list: ListId) -> Result<Vec<ListEdge>> {
    let mut statement = db.prepare_cached(
        "SELECT from_node, to_node, kind FROM list_edge WHERE list_id = ?1 ORDER BY from_node, to_node",
    )?;
    let rows = statement
        .query_map([list], |row| Ok(ListEdge { from: row.get(0)?, to: row.get(1)?, kind: row.get(2)? }))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn non_empty(text: &str) -> Result<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(Error::EmptyName);
    }
    Ok(trimmed.to_owned())
}

/// A path of `kind` edges from `from` to `to`, both included, if there is one.
fn path(edges: &[ListEdge], kind: ListEdgeKind, from: ListNodeId, to: ListNodeId) -> Option<Vec<ListNodeId>> {
    let mut parent: HashMap<ListNodeId, ListNodeId> = HashMap::new();
    let mut queue = VecDeque::from([from]);
    let mut seen = HashSet::from([from]);
    while let Some(node) = queue.pop_front() {
        if node == to {
            let mut path = vec![to];
            let mut at = to;
            while let Some(previous) = parent.get(&at) {
                path.push(*previous);
                at = *previous;
            }
            path.reverse();
            return Some(path);
        }
        for edge in edges.iter().filter(|edge| edge.kind == kind && edge.from == node) {
            if seen.insert(edge.to) {
                parent.insert(edge.to, node);
                queue.push_back(edge.to);
            }
        }
    }
    None
}

/// `nodes` reordered so each comes after its prerequisites, keeping the given order
/// where edges allow it.
fn topological(nodes: &[ListNodeId], edges: &[ListEdge]) -> Vec<ListNodeId> {
    let rank: HashMap<ListNodeId, usize> = nodes.iter().enumerate().map(|(at, node)| (*node, at)).collect();
    let prerequisites: Vec<&ListEdge> =
        edges.iter().filter(|edge| edge.kind == ListEdgeKind::Prerequisite).collect();
    let mut waiting: HashMap<ListNodeId, usize> = nodes.iter().map(|node| (*node, 0)).collect();
    for edge in &prerequisites {
        if let Some(count) = waiting.get_mut(&edge.to) {
            *count += 1;
        }
    }
    let mut ready: BTreeMap<usize, ListNodeId> =
        nodes.iter().filter(|node| waiting[*node] == 0).map(|node| (rank[node], *node)).collect();
    let mut ordered = Vec::with_capacity(nodes.len());
    while let Some((_, node)) = ready.pop_first() {
        ordered.push(node);
        for edge in prerequisites.iter().filter(|edge| edge.from == node) {
            let Some(count) = waiting.get_mut(&edge.to) else { continue };
            *count -= 1;
            if *count == 0 {
                ready.insert(rank[&edge.to], edge.to);
            }
        }
    }
    // Edges are acyclic, so every node is placed; keep any left over rather than drop it.
    let placed: HashSet<ListNodeId> = ordered.iter().copied().collect();
    ordered.extend(nodes.iter().filter(|node| !placed.contains(node)));
    ordered
}

impl Store {
    /// Every list, newest change first; with `work`, only lists holding that work.
    pub fn lists(&self, work: Option<WorkId>) -> Result<Vec<ListSummary>> {
        let mut statement = self.db.prepare(
            "SELECT id FROM list WHERE ?1 IS NULL OR id IN (SELECT list_id FROM list_node WHERE work_id = ?1) \
             ORDER BY COALESCE(updated_at, created_at) DESC, id DESC",
        )?;
        let ids: Vec<ListId> =
            statement.query_map([work], |row| row.get(0))?.collect::<rusqlite::Result<_>>()?;
        ids.into_iter().map(|list| summary(&self.db, list)).collect()
    }

    pub fn create_list(&mut self, name: &str, description: Option<&str>) -> Result<ListDetail> {
        let name = non_empty(name)?;
        let taken: bool =
            self.db
                .query_row("SELECT EXISTS (SELECT 1 FROM list WHERE name = ?1)", [&name], |row| row.get(0))?;
        if taken {
            return Err(Error::ListNameTaken(name));
        }
        let now = Timestamp::now();
        self.db.execute(
            "INSERT INTO list (name, description, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)",
            params![name, description, now],
        )?;
        self.list(ListId(self.db.last_insert_rowid()))
    }

    pub fn list(&self, list: ListId) -> Result<ListDetail> {
        let found = summary(&self.db, list)?;
        let mut statement = self.db.prepare_cached(
            "SELECT id, kind, work_id, label, note, ordinal, added_at FROM list_node \
             WHERE list_id = ?1 ORDER BY ordinal, id",
        )?;
        let rows: Vec<(ListNode, Option<WorkId>)> = statement
            .query_map([list], |row| {
                let node = ListNode {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    work: None,
                    label: row.get(3)?,
                    note: row.get(4)?,
                    ordinal: row.get(5)?,
                    added_at: row.get(6)?,
                    reading_state: None,
                };
                Ok((node, row.get(2)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut nodes = Vec::with_capacity(rows.len());
        for (mut node, work) in rows {
            if let Some(work) = work {
                node.work = Some(work_card(&self.db, work)?);
                node.reading_state = reading_state(&self.db, work)?;
            }
            nodes.push(node);
        }
        let mut citations = Vec::new();
        let mut cites = self.db.prepare_cached(
            "SELECT c.citing_id, c.cited_id FROM cites c \
             JOIN list_node a ON a.work_id = c.citing_id AND a.list_id = ?1 \
             JOIN list_node b ON b.work_id = c.cited_id AND b.list_id = ?1 ORDER BY 1, 2",
        )?;
        for pair in cites.query_map([list], |row| Ok((row.get(0)?, row.get(1)?)))? {
            citations.push(pair?);
        }
        Ok(ListDetail { list: found, nodes, edges: edges(&self.db, list)?, citations })
    }

    pub fn update_list(&mut self, list: ListId, patch: &ListPatch) -> Result<ListSummary> {
        let tx = self.db.transaction()?;
        summary(&tx, list)?;
        if let Some(name) = &patch.name {
            let name = non_empty(name)?;
            let taken: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM list WHERE name = ?1 AND id <> ?2)",
                params![name, list],
                |row| row.get(0),
            )?;
            if taken {
                return Err(Error::ListNameTaken(name));
            }
            tx.execute("UPDATE list SET name = ?2 WHERE id = ?1", params![list, name])?;
        }
        if let Some(description) = &patch.description {
            tx.execute("UPDATE list SET description = ?2 WHERE id = ?1", params![list, description])?;
        }
        match patch.archived {
            Some(true) => tx.execute(
                "UPDATE list SET archived_at = COALESCE(archived_at, ?2) WHERE id = ?1",
                params![list, Timestamp::now()],
            )?,
            Some(false) => tx.execute("UPDATE list SET archived_at = NULL WHERE id = ?1", [list])?,
            None => 0,
        };
        touch(&tx, list)?;
        let updated = summary(&tx, list)?;
        tx.commit()?;
        Ok(updated)
    }

    pub fn delete_list(&mut self, list: ListId) -> Result<()> {
        if self.db.execute("DELETE FROM list WHERE id = ?1", [list])? == 0 {
            return Err(Error::NotFound { record: Record::List, id: list.0 });
        }
        Ok(())
    }

    /// Adds a node at the end of the list.
    pub fn add_list_node(&mut self, list: ListId, node: &NewListNode) -> Result<ListNode> {
        let tx = self.db.transaction()?;
        summary(&tx, list)?;
        let (kind, work, label, remark) = match node {
            NewListNode::Work { work, note } => {
                work_card(&tx, *work)?;
                let present: bool = tx.query_row(
                    "SELECT EXISTS (SELECT 1 FROM list_node WHERE list_id = ?1 AND work_id = ?2)",
                    params![list, work],
                    |row| row.get(0),
                )?;
                if present {
                    return Err(Error::WorkAlreadyInList { list, work: *work });
                }
                (ListNodeKind::Work, Some(*work), None, note)
            }
            NewListNode::Topic { label, note } => (ListNodeKind::Topic, None, Some(non_empty(label)?), note),
            NewListNode::Claim { label, note } => (ListNodeKind::Claim, None, Some(non_empty(label)?), note),
        };
        tx.execute(
            "INSERT INTO list_node (list_id, kind, work_id, label, note, ordinal, added_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, (SELECT COALESCE(MAX(ordinal) + 1, 0) FROM list_node WHERE list_id = ?1), ?6)",
            params![list, kind, work, label, remark, Timestamp::now()],
        )?;
        let id = ListNodeId(tx.last_insert_rowid());
        touch(&tx, list)?;
        tx.commit()?;
        self.list_node(list, id)
    }

    fn list_node(&self, list: ListId, node: ListNodeId) -> Result<ListNode> {
        self.list(list)?
            .nodes
            .into_iter()
            .find(|found| found.id == node)
            .ok_or(Error::NotFound { record: Record::ListNode, id: node.0 })
    }

    pub fn update_list_node(
        &mut self,
        list: ListId,
        node: ListNodeId,
        patch: &ListNodePatch,
    ) -> Result<ListNode> {
        let tx = self.db.transaction()?;
        let kind: Option<ListNodeKind> = tx
            .query_row(
                "SELECT kind FROM list_node WHERE id = ?1 AND list_id = ?2",
                params![node, list],
                |row| row.get(0),
            )
            .optional()?;
        let kind = kind.ok_or(Error::NotFound { record: Record::ListNode, id: node.0 })?;
        if let Some(label) = &patch.label {
            if kind == ListNodeKind::Work {
                return Err(Error::WorkNodeLabel(node));
            }
            tx.execute("UPDATE list_node SET label = ?2 WHERE id = ?1", params![node, non_empty(label)?])?;
        }
        if let Some(note) = &patch.note {
            tx.execute("UPDATE list_node SET note = ?2 WHERE id = ?1", params![node, note])?;
        }
        touch(&tx, list)?;
        tx.commit()?;
        self.list_node(list, node)
    }

    /// Removes a node and its edges, and closes the gap in the order.
    pub fn remove_list_node(&mut self, list: ListId, node: ListNodeId) -> Result<()> {
        let tx = self.db.transaction()?;
        if tx.execute("DELETE FROM list_node WHERE id = ?1 AND list_id = ?2", params![node, list])? == 0 {
            return Err(Error::NotFound { record: Record::ListNode, id: node.0 });
        }
        for (ordinal, id) in node_ids(&tx, list)?.into_iter().enumerate() {
            tx.execute("UPDATE list_node SET ordinal = ?2 WHERE id = ?1", params![id, ordinal as i64])?;
        }
        touch(&tx, list)?;
        tx.commit()?;
        Ok(())
    }

    /// Adds an edge between two of the list's nodes. An edge that would close a cycle of
    /// its kind is refused with the cycle.
    pub fn add_list_edge(&mut self, list: ListId, edge: ListEdge) -> Result<ListEdge> {
        let tx = self.db.transaction()?;
        summary(&tx, list)?;
        let members: HashSet<ListNodeId> = node_ids(&tx, list)?.into_iter().collect();
        for node in [edge.from, edge.to] {
            if !members.contains(&node) {
                return Err(Error::NotFound { record: Record::ListNode, id: node.0 });
            }
        }
        if edge.from == edge.to {
            return Err(Error::EdgeCycle(vec![edge.from, edge.to]));
        }
        if let Some(back) = path(&edges(&tx, list)?, edge.kind, edge.to, edge.from) {
            return Err(Error::EdgeCycle([edge.from].into_iter().chain(back).collect()));
        }
        tx.execute(
            "INSERT INTO list_edge (list_id, from_node, to_node, kind) VALUES (?1, ?2, ?3, ?4) ON CONFLICT DO NOTHING",
            params![list, edge.from, edge.to, edge.kind],
        )?;
        touch(&tx, list)?;
        tx.commit()?;
        Ok(edge)
    }

    pub fn remove_list_edge(&mut self, list: ListId, edge: ListEdge) -> Result<()> {
        summary(&self.db, list)?;
        let removed = self.db.execute(
            "DELETE FROM list_edge WHERE list_id = ?1 AND from_node = ?2 AND to_node = ?3 AND kind = ?4",
            params![list, edge.from, edge.to, edge.kind],
        )?;
        if removed == 0 {
            return Err(Error::ListEdgeNotFound { list, from: edge.from, to: edge.to, kind: edge.kind });
        }
        touch(&self.db, list)
    }

    pub fn order_list(&mut self, list: ListId, order: &ListOrder) -> Result<ListDetail> {
        let tx = self.db.transaction()?;
        summary(&tx, list)?;
        let current = node_ids(&tx, list)?;
        let ordered = match order {
            ListOrder::Nodes(nodes) => {
                let given: HashSet<ListNodeId> = nodes.iter().copied().collect();
                if nodes.len() != current.len()
                    || given.len() != nodes.len()
                    || current.iter().any(|n| !given.contains(n))
                {
                    return Err(Error::OrderMismatch(list));
                }
                nodes.clone()
            }
            ListOrder::Strategy(OrderStrategy::Topological) => topological(&current, &edges(&tx, list)?),
            ListOrder::Strategy(OrderStrategy::Year) => {
                let mut keyed = Vec::with_capacity(current.len());
                for node in &current {
                    let year: Option<Year> = tx.query_row(
                        "SELECT w.year FROM list_node n LEFT JOIN work w ON w.id = n.work_id WHERE n.id = ?1",
                        [node],
                        |row| row.get(0),
                    )?;
                    keyed.push((year.map_or(i32::MAX, |year| year.0), *node));
                }
                keyed.sort_by_key(|(year, _)| *year);
                keyed.into_iter().map(|(_, node)| node).collect()
            }
        };
        for (ordinal, node) in ordered.iter().enumerate() {
            tx.execute("UPDATE list_node SET ordinal = ?2 WHERE id = ?1", params![node, ordinal as i64])?;
        }
        touch(&tx, list)?;
        tx.commit()?;
        self.list(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edge(from: i64, to: i64) -> ListEdge {
        ListEdge { from: ListNodeId(from), to: ListNodeId(to), kind: ListEdgeKind::Prerequisite }
    }

    #[test]
    fn should_find_the_path_when_edges_of_the_kind_connect_two_nodes() {
        let edges = [edge(1, 2), edge(2, 3), ListEdge { kind: ListEdgeKind::Covers, ..edge(3, 4) }];
        let ids = |ids: &[i64]| ids.iter().map(|id| ListNodeId(*id)).collect::<Vec<_>>();
        assert_eq!(
            path(&edges, ListEdgeKind::Prerequisite, ListNodeId(1), ListNodeId(3)),
            Some(ids(&[1, 2, 3]))
        );
        assert_eq!(
            path(&edges, ListEdgeKind::Prerequisite, ListNodeId(1), ListNodeId(4)),
            None,
            "another kind"
        );
        assert_eq!(
            path(&edges, ListEdgeKind::Prerequisite, ListNodeId(3), ListNodeId(1)),
            None,
            "against direction"
        );
    }

    #[test]
    fn should_put_prerequisites_first_and_keep_order_otherwise_when_sorting_topologically() {
        let nodes: Vec<ListNodeId> = [1, 2, 3, 4].map(ListNodeId).to_vec();
        let ordered = topological(&nodes, &[edge(4, 1), edge(3, 2)]);
        assert_eq!(ordered, [3, 2, 4, 1].map(ListNodeId), "the earliest ready node goes next");
        assert_eq!(topological(&nodes, &[]), nodes);
        let unknown = topological(&nodes, &[edge(9, 1)]);
        assert_eq!(unknown.len(), 4, "an edge from outside the list leaves its target placed");
    }
}
