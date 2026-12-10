use std::cmp::Reverse;
use std::collections::VecDeque;

use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

use crate::error::{VaultError, VaultResult};

const EXCALIDRAW_EXT: &str = ".excalidraw.md";
const MARKDOWN_EXT: &str = ".md";

/// Document kind stored in the vault knowledge graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DocKind {
    Markdown,
    Excalidraw,
    Canvas,
    Base,
}

/// Origin of a link within a vault document.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LinkSource {
    Body,
    Frontmatter(String),
    Excalidraw,
    Canvas,
}

/// Raw outgoing link extracted from a document before graph resolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphRawLink {
    pub target: String,
    pub subpath: Option<String>,
    pub is_embed: bool,
    pub is_markdown_link: bool,
    pub line: usize,
    pub context: String,
    pub source: LinkSource,
}

/// Document input record used to build [`VaultGraph`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphDocInput {
    pub rel_path: String,
    pub kind: DocKind,
    pub aliases: Vec<String>,
    pub tags: Vec<String>,
    pub outlinks: Vec<GraphRawLink>,
}

/// Incoming link pointing to a target document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphBacklink {
    pub source_path: String,
    pub source_kind: DocKind,
    pub line: usize,
    pub context: String,
    pub is_embed: bool,
    pub source: LinkSource,
}

/// Outgoing link originating from a source document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphOutlink {
    pub raw_target: String,
    pub resolved_path: Option<String>,
    pub subpath: Option<String>,
    pub is_embed: bool,
    pub line: usize,
    pub context: String,
    pub source: LinkSource,
}

/// Node in a k-hop [`GraphNeighborhood`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NeighborNode {
    pub rel_path: String,
    pub hop: usize,
    pub in_degree: usize,
    pub out_degree: usize,
}

/// Directed edge in a k-hop [`GraphNeighborhood`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NeighborEdge {
    pub from: String,
    pub to: String,
    pub source: LinkSource,
}

/// K-hop neighborhood subgraph around a center document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphNeighborhood {
    pub center: String,
    pub nodes: Vec<NeighborNode>,
    pub edges: Vec<NeighborEdge>,
}

/// Suggested repair target for an [`UnresolvedLink`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkSuggestion {
    pub rel_path: String,
    pub reason: String,
    pub score: f32,
}

/// Unresolved outgoing link in the vault.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnresolvedLink {
    pub source_path: String,
    pub target: String,
    pub line: usize,
    pub source: LinkSource,
    pub suggestions: Vec<LinkSuggestion>,
}

/// Degree summary entry returned by [`VaultGraph::hubs`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubEntry {
    pub rel_path: String,
    pub in_degree: usize,
    pub out_degree: usize,
    pub total_degree: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ResolvedOutlinkRecord {
    raw_target: String,
    resolved_id: Option<u32>,
    subpath: Option<String>,
    is_embed: bool,
    line: usize,
    context: String,
    source: LinkSource,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BacklinkRecord {
    source_id: u32,
    line: usize,
    context: String,
    is_embed: bool,
    source: LinkSource,
}

/// CSR-backed vault knowledge graph with Obsidian wikilink resolution, backlinks,
/// neighborhood traversal, hub/orphan analytics, shortest paths, and Personalized PageRank.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VaultGraph {
    paths: Vec<String>,
    kinds: Vec<DocKind>,
    aliases: Vec<Vec<String>>,
    tags: Vec<Vec<String>>,
    path_to_id: FxHashMap<String, u32>,
    by_bare_key: FxHashMap<String, Vec<u32>>,

    // Explicit resolved-link CSR (unique edges, excluding self-loops).
    fwd_row_ptr: Vec<usize>,
    fwd_col_idx: Vec<u32>,
    rev_row_ptr: Vec<usize>,
    rev_col_idx: Vec<u32>,

    // Weighted CSR including explicit links + rare shared tags for Personalized PageRank.
    ppr_row_ptr: Vec<usize>,
    ppr_col_idx: Vec<u32>,
    ppr_weights: Vec<f32>,

    doc_outlinks: Vec<Vec<ResolvedOutlinkRecord>>,
    doc_backlinks: Vec<Vec<BacklinkRecord>>,
    unresolved_links: Vec<UnresolvedLink>,
}

impl VaultGraph {
    /// Builds a [`VaultGraph`] from document inputs, resolving links with Obsidian's
    /// `getFirstLinkpathDest` shortest-path semantics and constructing CSR indices.
    pub fn build(docs: &[GraphDocInput]) -> Self {
        let mut graph = Self::default();

        for doc in docs {
            if graph.path_to_id.contains_key(&doc.rel_path) {
                continue;
            }
            let doc_id = graph.paths.len() as u32;
            graph.path_to_id.insert(doc.rel_path.clone(), doc_id);
            graph.paths.push(doc.rel_path.clone());
            graph.kinds.push(doc.kind);
            graph.aliases.push(doc.aliases.clone());
            graph.tags.push(normalize_doc_tags(&doc.tags));

            register_bare_keys(&doc.rel_path, doc_id, &mut graph.by_bare_key);
        }

        let num_docs = graph.paths.len();
        graph.doc_outlinks = vec![Vec::new(); num_docs];
        graph.doc_backlinks = vec![Vec::new(); num_docs];

        let mut fwd_adj: Vec<Vec<u32>> = vec![Vec::new(); num_docs];
        let mut rev_adj: Vec<Vec<u32>> = vec![Vec::new(); num_docs];
        let mut ppr_adj: Vec<FxHashMap<u32, f32>> = vec![FxHashMap::default(); num_docs];

        let mut doc_inputs_by_id: Vec<Option<&GraphDocInput>> = vec![None; num_docs];
        for doc in docs {
            if let Some(&id) = graph.path_to_id.get(&doc.rel_path)
                && doc_inputs_by_id[id as usize].is_none()
            {
                doc_inputs_by_id[id as usize] = Some(doc);
            }
        }

        let candidate_entries: Vec<CandidateSuggestionEntry> = graph
            .paths
            .iter()
            .enumerate()
            .map(|(idx, rel_path)| build_candidate_suggestion_entry(rel_path, &graph.aliases[idx]))
            .collect();

        for (src_idx, doc_opt) in doc_inputs_by_id.iter().enumerate() {
            let Some(doc) = doc_opt else {
                continue;
            };
            let src_id = src_idx as u32;

            for raw in &doc.outlinks {
                let target_trimmed = raw.target.trim();
                if target_trimmed.is_empty() {
                    if raw.subpath.is_some() {
                        graph.doc_outlinks[src_idx].push(ResolvedOutlinkRecord {
                            raw_target: raw.target.clone(),
                            resolved_id: Some(src_id),
                            subpath: raw.subpath.clone(),
                            is_embed: raw.is_embed,
                            line: raw.line,
                            context: raw.context.clone(),
                            source: raw.source.clone(),
                        });
                    }
                    continue;
                }

                let resolved_id = graph.resolve_link_id(&doc.rel_path, target_trimmed);
                graph.doc_outlinks[src_idx].push(ResolvedOutlinkRecord {
                    raw_target: raw.target.clone(),
                    resolved_id,
                    subpath: raw.subpath.clone(),
                    is_embed: raw.is_embed,
                    line: raw.line,
                    context: raw.context.clone(),
                    source: raw.source.clone(),
                });

                match resolved_id {
                    Some(dst_id) => {
                        if dst_id != src_id {
                            graph.doc_backlinks[dst_id as usize].push(BacklinkRecord {
                                source_id: src_id,
                                line: raw.line,
                                context: raw.context.clone(),
                                is_embed: raw.is_embed,
                                source: raw.source.clone(),
                            });
                            fwd_adj[src_idx].push(dst_id);
                            rev_adj[dst_id as usize].push(src_id);
                            *ppr_adj[src_idx].entry(dst_id).or_insert(0.0) += 1.0;
                            *ppr_adj[dst_id as usize].entry(src_id).or_insert(0.0) += 0.75;
                        }
                    }
                    None => {
                        let suggestions = suggest_link_targets(
                            src_idx,
                            target_trimmed,
                            &graph.paths,
                            &candidate_entries,
                        );
                        graph.unresolved_links.push(UnresolvedLink {
                            source_path: doc.rel_path.clone(),
                            target: raw.target.clone(),
                            line: raw.line,
                            source: raw.source.clone(),
                            suggestions,
                        });
                    }
                }
            }
        }

        // Build explicit CSR forward and reverse arrays.
        let (fwd_row_ptr, fwd_col_idx) = build_csr_unweighted(&mut fwd_adj);
        let (rev_row_ptr, rev_col_idx) = build_csr_unweighted(&mut rev_adj);
        graph.fwd_row_ptr = fwd_row_ptr;
        graph.fwd_col_idx = fwd_col_idx;
        graph.rev_row_ptr = rev_row_ptr;
        graph.rev_col_idx = rev_col_idx;

        // Sort backlink records deterministically by source path then line.
        for list in &mut graph.doc_backlinks {
            list.sort_by(|a, b| {
                graph.paths[a.source_id as usize]
                    .cmp(&graph.paths[b.source_id as usize])
                    .then_with(|| a.line.cmp(&b.line))
            });
        }
        graph.unresolved_links.sort_by(|a, b| {
            a.source_path
                .cmp(&b.source_path)
                .then_with(|| a.line.cmp(&b.line))
                .then_with(|| a.target.cmp(&b.target))
        });

        // Add rare shared tag edges into the weighted PPR graph.
        let max_rare_df = 5_usize.max(num_docs / 20);
        let mut tag_docs: FxHashMap<&str, Vec<u32>> = FxHashMap::default();
        for (doc_idx, doc_tags) in graph.tags.iter().enumerate() {
            for tag in doc_tags {
                tag_docs
                    .entry(tag.as_str())
                    .or_default()
                    .push(doc_idx as u32);
            }
        }

        for docs_with_tag in tag_docs.values() {
            let df = docs_with_tag.len();
            if df < 2 || df > max_rare_df {
                continue;
            }
            let tag_weight = 0.3 / ((df - 1) as f32).sqrt();
            for i in 0..df {
                for j in (i + 1)..df {
                    let u = docs_with_tag[i];
                    let v = docs_with_tag[j];
                    if u != v {
                        *ppr_adj[u as usize].entry(v).or_insert(0.0) += tag_weight;
                        *ppr_adj[v as usize].entry(u).or_insert(0.0) += tag_weight;
                    }
                }
            }
        }

        let (ppr_row_ptr, ppr_col_idx, ppr_weights) = build_csr_weighted(ppr_adj);
        graph.ppr_row_ptr = ppr_row_ptr;
        graph.ppr_col_idx = ppr_col_idx;
        graph.ppr_weights = ppr_weights;

        graph
    }

    /// Returns the `doc_id` for a vault-relative path.
    pub fn doc_id(&self, rel_path: &str) -> Option<u32> {
        self.path_to_id.get(rel_path).copied()
    }

    /// Returns the vault-relative path for a `doc_id`.
    pub fn doc_path(&self, doc_id: u32) -> Option<&str> {
        self.paths.get(doc_id as usize).map(String::as_str)
    }

    /// Resolves `raw_target` from `source_path` using Obsidian `getFirstLinkpathDest` rules.
    pub fn resolve_link(&self, source_path: &str, raw_target: &str) -> Option<&str> {
        self.resolve_link_id(source_path, raw_target)
            .and_then(|id| self.doc_path(id))
    }

    /// Returns incoming backlinks to `rel_path`.
    pub fn backlinks(&self, rel_path: &str) -> VaultResult<Vec<GraphBacklink>> {
        let id = self.require_doc_id(rel_path)?;
        Ok(self.doc_backlinks[id as usize]
            .iter()
            .map(|rec| GraphBacklink {
                source_path: self.paths[rec.source_id as usize].clone(),
                source_kind: self.kinds[rec.source_id as usize],
                line: rec.line,
                context: rec.context.clone(),
                is_embed: rec.is_embed,
                source: rec.source.clone(),
            })
            .collect())
    }

    /// Returns outgoing links from `rel_path`, including unresolved targets.
    pub fn outlinks(&self, rel_path: &str) -> VaultResult<Vec<GraphOutlink>> {
        let id = self.require_doc_id(rel_path)?;
        Ok(self.doc_outlinks[id as usize]
            .iter()
            .map(|rec| GraphOutlink {
                raw_target: rec.raw_target.clone(),
                resolved_path: rec.resolved_id.map(|dst| self.paths[dst as usize].clone()),
                subpath: rec.subpath.clone(),
                is_embed: rec.is_embed,
                line: rec.line,
                context: rec.context.clone(),
                source: rec.source.clone(),
            })
            .collect())
    }

    /// Returns the k-hop undirected neighborhood (covering both outlinks and backlinks)
    /// around `rel_path`, bounded by `hops` and `limit` nodes.
    pub fn neighborhood(
        &self,
        rel_path: &str,
        hops: usize,
        limit: usize,
    ) -> VaultResult<GraphNeighborhood> {
        let center_id = self.require_doc_id(rel_path)?;
        let center = self.paths[center_id as usize].clone();

        if limit == 0 {
            return Ok(GraphNeighborhood {
                center,
                nodes: Vec::new(),
                edges: Vec::new(),
            });
        }

        let mut visited: FxHashMap<u32, usize> = FxHashMap::default();
        let mut order: Vec<(u32, usize)> = Vec::new();
        let mut queue: VecDeque<(u32, usize)> = VecDeque::new();

        visited.insert(center_id, 0);
        order.push((center_id, 0));
        queue.push_back((center_id, 0));

        while let Some((u, dist)) = queue.pop_front() {
            if dist >= hops || order.len() >= limit {
                continue;
            }
            for v in self.undirected_neighbors_sorted(u) {
                if let std::collections::hash_map::Entry::Vacant(e) = visited.entry(v) {
                    e.insert(dist + 1);
                    order.push((v, dist + 1));
                    if order.len() >= limit {
                        break;
                    }
                    queue.push_back((v, dist + 1));
                }
            }
        }

        let nodes: Vec<NeighborNode> = order
            .iter()
            .map(|&(id, hop)| NeighborNode {
                rel_path: self.paths[id as usize].clone(),
                hop,
                in_degree: self.in_degree(id),
                out_degree: self.out_degree(id),
            })
            .collect();

        let mut edge_set: FxHashSet<(u32, u32, LinkSource)> = FxHashSet::default();
        let mut edges = Vec::new();
        for &(u, _) in &order {
            for rec in &self.doc_outlinks[u as usize] {
                if let Some(v) = rec.resolved_id
                    && u != v
                    && visited.contains_key(&v)
                    && edge_set.insert((u, v, rec.source.clone()))
                {
                    edges.push(NeighborEdge {
                        from: self.paths[u as usize].clone(),
                        to: self.paths[v as usize].clone(),
                        source: rec.source.clone(),
                    });
                }
            }
        }

        edges.sort_by(|a, b| a.from.cmp(&b.from).then_with(|| a.to.cmp(&b.to)));

        Ok(GraphNeighborhood {
            center,
            nodes,
            edges,
        })
    }

    /// Returns sorted paths of documents with zero resolved incoming and zero resolved outgoing links.
    pub fn orphans(&self) -> Vec<String> {
        let mut out: Vec<String> = (0..self.paths.len())
            .filter(|&i| {
                let id = i as u32;
                self.in_degree(id) == 0 && self.out_degree(id) == 0
            })
            .map(|i| self.paths[i].clone())
            .collect();
        out.sort();
        out
    }

    /// Returns the top `limit` hub documents sorted by total degree descending.
    pub fn hubs(&self, limit: usize) -> Vec<HubEntry> {
        if limit == 0 {
            return Vec::new();
        }
        let mut entries: Vec<HubEntry> = (0..self.paths.len())
            .filter_map(|i| {
                let id = i as u32;
                let in_deg = self.in_degree(id);
                let out_deg = self.out_degree(id);
                let total = in_deg + out_deg;
                if total == 0 {
                    None
                } else {
                    Some(HubEntry {
                        rel_path: self.paths[i].clone(),
                        in_degree: in_deg,
                        out_degree: out_deg,
                        total_degree: total,
                    })
                }
            })
            .collect();

        entries.sort_by(|a, b| {
            b.total_degree
                .cmp(&a.total_degree)
                .then_with(|| b.in_degree.cmp(&a.in_degree))
                .then_with(|| a.rel_path.cmp(&b.rel_path))
        });
        entries.truncate(limit);
        entries
    }

    /// Returns all unresolved links across the vault.
    pub fn unresolved(&self) -> Vec<UnresolvedLink> {
        self.unresolved_links.clone()
    }

    /// Finds a shortest path between `from` and `to` using bidirectional BFS
    /// (treating both outlinks and backlinks as connections).
    pub fn shortest_path(&self, from: &str, to: &str) -> VaultResult<Option<Vec<String>>> {
        self.shortest_path_with_direction(from, to, true)
    }

    /// Finds a shortest path between `from` and `to` with configurable directionality.
    pub fn shortest_path_with_direction(
        &self,
        from: &str,
        to: &str,
        bidirectional: bool,
    ) -> VaultResult<Option<Vec<String>>> {
        let from_id = self.require_doc_id(from)?;
        let to_id = self.require_doc_id(to)?;

        if from_id == to_id {
            return Ok(Some(vec![self.paths[from_id as usize].clone()]));
        }

        let num_docs = self.paths.len();
        let mut parent: Vec<Option<u32>> = vec![None; num_docs];
        let mut visited: Vec<bool> = vec![false; num_docs];
        let mut queue: VecDeque<u32> = VecDeque::new();

        visited[from_id as usize] = true;
        queue.push_back(from_id);

        while let Some(u) = queue.pop_front() {
            let neighbors: Vec<u32> = if bidirectional {
                self.undirected_neighbors_sorted(u)
            } else {
                self.fwd_neighbors(u).to_vec()
            };

            for v in neighbors {
                if !visited[v as usize] {
                    visited[v as usize] = true;
                    parent[v as usize] = Some(u);
                    if v == to_id {
                        return Ok(Some(self.reconstruct_path(from_id, to_id, &parent)));
                    }
                    queue.push_back(v);
                }
            }
        }

        Ok(None)
    }

    /// Runs Personalized PageRank over the weighted CSR graph (explicit links + rare shared tags).
    /// Returns non-zero `(doc_id, score)` entries sorted descending by score.
    pub fn personalized_pagerank(
        &self,
        seeds: &[(u32, f32)],
        iterations: usize,
        alpha: f32,
    ) -> Vec<(u32, f32)> {
        let num_docs = self.paths.len();
        if num_docs == 0 || seeds.is_empty() {
            return Vec::new();
        }

        let mut seed_vec = vec![0.0_f32; num_docs];
        let mut seed_sum = 0.0_f32;
        for &(doc_id, weight) in seeds {
            if (doc_id as usize) < num_docs && weight > 0.0 && weight.is_finite() {
                seed_vec[doc_id as usize] += weight;
                seed_sum += weight;
            }
        }
        if seed_sum <= 0.0 {
            return Vec::new();
        }
        for val in &mut seed_vec {
            *val /= seed_sum;
        }

        let alpha = alpha.clamp(0.0, 1.0);
        let mut rank = seed_vec.clone();
        let mut next_rank = vec![0.0_f32; num_docs];

        for _ in 0..iterations {
            next_rank.fill(0.0);
            let mut dangling_mass = 0.0_f32;

            for u in 0..num_docs {
                let r = rank[u];
                if r == 0.0 {
                    continue;
                }
                let start = self.ppr_row_ptr[u];
                let end = self.ppr_row_ptr[u + 1];
                if start == end {
                    dangling_mass += r;
                    continue;
                }
                for idx in start..end {
                    let v = self.ppr_col_idx[idx] as usize;
                    let w = self.ppr_weights[idx];
                    next_rank[v] += alpha * r * w;
                }
            }

            let teleport = (1.0 - alpha) + alpha * dangling_mass;
            for u in 0..num_docs {
                if seed_vec[u] > 0.0 {
                    next_rank[u] += teleport * seed_vec[u];
                }
            }

            std::mem::swap(&mut rank, &mut next_rank);
        }

        let mut results: Vec<(u32, f32)> = rank
            .into_iter()
            .enumerate()
            .filter_map(|(id, score)| {
                if score > 0.0 && score.is_finite() {
                    Some((id as u32, score))
                } else {
                    None
                }
            })
            .collect();

        results.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        results
    }

    fn require_doc_id(&self, rel_path: &str) -> VaultResult<u32> {
        self.doc_id(rel_path).ok_or_else(|| {
            VaultError::not_found(format!("document '{rel_path}' not found in vault graph"))
        })
    }

    fn in_degree(&self, doc_id: u32) -> usize {
        let i = doc_id as usize;
        self.rev_row_ptr[i + 1] - self.rev_row_ptr[i]
    }

    fn out_degree(&self, doc_id: u32) -> usize {
        let i = doc_id as usize;
        self.fwd_row_ptr[i + 1] - self.fwd_row_ptr[i]
    }

    fn fwd_neighbors(&self, doc_id: u32) -> &[u32] {
        let i = doc_id as usize;
        &self.fwd_col_idx[self.fwd_row_ptr[i]..self.fwd_row_ptr[i + 1]]
    }

    fn rev_neighbors(&self, doc_id: u32) -> &[u32] {
        let i = doc_id as usize;
        &self.rev_col_idx[self.rev_row_ptr[i]..self.rev_row_ptr[i + 1]]
    }

    fn undirected_neighbors_sorted(&self, doc_id: u32) -> Vec<u32> {
        let fwd = self.fwd_neighbors(doc_id);
        let rev = self.rev_neighbors(doc_id);
        let mut combined = Vec::with_capacity(fwd.len() + rev.len());
        combined.extend_from_slice(fwd);
        combined.extend_from_slice(rev);
        combined.sort_unstable();
        combined.dedup();
        combined
    }

    fn reconstruct_path(&self, from_id: u32, to_id: u32, parent: &[Option<u32>]) -> Vec<String> {
        let mut rev_path = vec![to_id];
        let mut cur = to_id;
        while cur != from_id {
            match parent[cur as usize] {
                Some(prev) => {
                    rev_path.push(prev);
                    cur = prev;
                }
                None => break,
            }
        }
        rev_path.reverse();
        rev_path
            .into_iter()
            .map(|id| self.paths[id as usize].clone())
            .collect()
    }

    fn resolve_link_id(&self, source_path: &str, raw_target: &str) -> Option<u32> {
        let stripped_subpath = raw_target
            .split_once('#')
            .map_or(raw_target, |(left, _)| left)
            .trim()
            .replace('\\', "/");

        if stripped_subpath.is_empty() {
            return None;
        }

        if is_relative_target(&stripped_subpath) {
            return self.resolve_relative_target(source_path, &stripped_subpath);
        }

        let clean_target = stripped_subpath.trim_start_matches('/');
        if clean_target.is_empty() {
            return None;
        }

        let target_lower = clean_target.to_lowercase();
        let bare_lower = target_lower.rsplit('/').next().unwrap_or(&target_lower);

        let candidates = self.by_bare_key.get(bare_lower)?;
        let src_dirs = dir_segments(source_path);

        type CandidateKey<'a> = (bool, bool, Reverse<usize>, usize, usize, &'a str);
        let mut best: Option<(u32, CandidateKey<'_>)> = None;

        for &cand_id in candidates {
            let cand_path = &self.paths[cand_id as usize];
            let Some(exact_case) = match_candidate_path(cand_path, clean_target, &target_lower)
            else {
                continue;
            };

            let dst_dirs = dir_segments(cand_path);
            let same_folder = src_dirs == dst_dirs;
            let shared = src_dirs
                .iter()
                .zip(dst_dirs.iter())
                .take_while(|(a, b)| a == b)
                .count();
            let hops = (src_dirs.len() - shared) + (dst_dirs.len() - shared);
            let key = (
                !exact_case,
                !same_folder,
                Reverse(shared),
                hops,
                cand_path.len(),
                cand_path.as_str(),
            );

            match &best {
                Some((_, best_key)) if &key >= best_key => {}
                _ => best = Some((cand_id, key)),
            }
        }

        best.map(|(id, _)| id)
    }

    fn resolve_relative_target(&self, source_path: &str, rel_target: &str) -> Option<u32> {
        let mut stack: Vec<&str> = dir_segments(source_path);
        for seg in rel_target.split('/') {
            match seg {
                "" | "." => {}
                ".." => {
                    stack.pop()?;
                }
                other => stack.push(other),
            }
        }
        if stack.is_empty() {
            return None;
        }
        let resolved_rel = stack.join("/");
        let resolved_lower = resolved_rel.to_lowercase();
        let bare_lower = resolved_lower.rsplit('/').next().unwrap_or(&resolved_lower);

        let candidates = self.by_bare_key.get(bare_lower)?;
        let mut best: Option<(u32, (bool, usize, &str))> = None;

        for &cand_id in candidates {
            let cand_path = &self.paths[cand_id as usize];
            let Some(exact_case) = match_exact_full_path(cand_path, &resolved_rel, &resolved_lower)
            else {
                continue;
            };
            let key = (!exact_case, cand_path.len(), cand_path.as_str());
            match &best {
                Some((_, best_key)) if &key >= best_key => {}
                _ => best = Some((cand_id, key)),
            }
        }

        best.map(|(id, _)| id)
    }
}

fn is_relative_target(target: &str) -> bool {
    target == "." || target == ".." || target.starts_with("./") || target.starts_with("../")
}

fn dir_segments(path: &str) -> Vec<&str> {
    match path.rsplit_once('/') {
        Some((dir, _)) if !dir.is_empty() => dir.split('/').collect(),
        _ => Vec::new(),
    }
}

fn register_bare_keys(rel_path: &str, doc_id: u32, map: &mut FxHashMap<String, Vec<u32>>) {
    let file_name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    let lower_name = file_name.to_lowercase();
    let mut keys = Vec::with_capacity(3);
    keys.push(lower_name.clone());

    if let Some(stem) = lower_name.strip_suffix(MARKDOWN_EXT) {
        if !stem.is_empty() {
            keys.push(stem.to_string());
        }
        if let Some(excal_stem) = lower_name.strip_suffix(EXCALIDRAW_EXT)
            && !excal_stem.is_empty()
        {
            keys.push(excal_stem.to_string());
        }
    }

    for key in keys {
        let entry = map.entry(key).or_default();
        if !entry.contains(&doc_id) {
            entry.push(doc_id);
        }
    }
}

/// Returns `Some(is_exact_case)` if `cand_path` matches `target` as a full vault path
/// or a path-boundary suffix (with `.md` / `.excalidraw.md` stem allowance for Markdown files).
fn match_candidate_path(cand_path: &str, target: &str, target_lower: &str) -> Option<bool> {
    let cand_lower = cand_path.to_lowercase();
    let mut variants: Vec<(&str, &str)> = vec![(cand_path, &cand_lower)];

    if let (Some(c_stem), Some(cl_stem)) = (
        cand_path.strip_suffix(MARKDOWN_EXT),
        cand_lower.strip_suffix(MARKDOWN_EXT),
    ) {
        variants.push((c_stem, cl_stem));
    }
    if let (Some(c_stem), Some(cl_stem)) = (
        cand_path.strip_suffix(EXCALIDRAW_EXT),
        cand_lower.strip_suffix(EXCALIDRAW_EXT),
    ) {
        variants.push((c_stem, cl_stem));
    }

    let mut matched_ci = false;
    for (orig_v, lower_v) in variants {
        if path_matches_suffix(orig_v, target) {
            return Some(true);
        }
        if path_matches_suffix(lower_v, target_lower) {
            matched_ci = true;
        }
    }

    if matched_ci { Some(false) } else { None }
}

fn match_exact_full_path(cand_path: &str, target: &str, target_lower: &str) -> Option<bool> {
    let cand_lower = cand_path.to_lowercase();
    let mut variants: Vec<(&str, &str)> = vec![(cand_path, &cand_lower)];

    if let (Some(c_stem), Some(cl_stem)) = (
        cand_path.strip_suffix(MARKDOWN_EXT),
        cand_lower.strip_suffix(MARKDOWN_EXT),
    ) {
        variants.push((c_stem, cl_stem));
    }
    if let (Some(c_stem), Some(cl_stem)) = (
        cand_path.strip_suffix(EXCALIDRAW_EXT),
        cand_lower.strip_suffix(EXCALIDRAW_EXT),
    ) {
        variants.push((c_stem, cl_stem));
    }

    let mut matched_ci = false;
    for (orig_v, lower_v) in variants {
        if orig_v == target {
            return Some(true);
        }
        if lower_v == target_lower {
            matched_ci = true;
        }
    }

    if matched_ci { Some(false) } else { None }
}

fn path_matches_suffix(candidate_variant: &str, target: &str) -> bool {
    if candidate_variant == target {
        return true;
    }
    candidate_variant
        .strip_suffix(target)
        .is_some_and(|prefix| prefix.ends_with('/'))
}

fn normalize_doc_tags(raw_tags: &[String]) -> Vec<String> {
    let mut seen = FxHashSet::default();
    let mut out = Vec::new();
    for t in raw_tags {
        let norm = t.trim().trim_start_matches('#').to_lowercase();
        if !norm.is_empty() && seen.insert(norm.clone()) {
            out.push(norm);
        }
    }
    out
}

const MIN_LINK_SUGGESTION_SCORE: f32 = 0.55;
const MAX_LINK_SUGGESTIONS: usize = 3;

struct CandidateSuggestionEntry {
    stem_slug: String,
    path_segments: Vec<String>,
    stem_tokens: FxHashSet<String>,
    alias_slugs: Vec<String>,
}

fn strip_markdown_ext(s: &str) -> &str {
    if let Some((prefix, ext)) = s.rsplit_once('.')
        && ext.eq_ignore_ascii_case("md")
    {
        if let Some((inner, excal)) = prefix.rsplit_once('.')
            && excal.eq_ignore_ascii_case("excalidraw")
        {
            return inner;
        }
        return prefix;
    }
    s
}

fn normalize_slug(s: &str) -> String {
    strip_markdown_ext(s.trim())
        .to_lowercase()
        .chars()
        .filter(|c| !matches!(c, ' ' | '_' | '-'))
        .collect()
}

fn alnum_lower_tokens(s: &str) -> FxHashSet<String> {
    strip_markdown_ext(s)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .map(|tok| tok.to_lowercase())
        .collect()
}

fn normalized_path_segments(path: &str) -> Vec<String> {
    let clean = strip_markdown_ext(path.trim()).replace('\\', "/");
    clean
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != "." && *seg != "..")
        .map(normalize_slug)
        .filter(|seg| !seg.is_empty())
        .collect()
}

fn build_candidate_suggestion_entry(
    rel_path: &str,
    aliases: &[String],
) -> CandidateSuggestionEntry {
    let file_name = rel_path.rsplit('/').next().unwrap_or(rel_path);
    let stem_slug = normalize_slug(file_name);
    let stem_tokens = alnum_lower_tokens(file_name);
    let path_segments = normalized_path_segments(rel_path);
    let alias_slugs = aliases
        .iter()
        .map(|a| normalize_slug(a))
        .filter(|s| !s.is_empty())
        .collect();

    CandidateSuggestionEntry {
        stem_slug,
        path_segments,
        stem_tokens,
        alias_slugs,
    }
}

fn levenshtein_similarity(a: &str, b: &str) -> f32 {
    if a.is_empty() && b.is_empty() {
        return 0.0;
    }
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    let m = a_chars.len();
    let n = b_chars.len();
    let max_len = m.max(n);
    if max_len == 0 {
        return 0.0;
    }

    let mut prev: Vec<usize> = (0..=n).collect();
    let mut curr: Vec<usize> = vec![0; n + 1];

    for i in 1..=m {
        curr[0] = i;
        for j in 1..=n {
            let cost = usize::from(a_chars[i - 1] != b_chars[j - 1]);
            curr[j] = (prev[j] + 1).min(curr[j - 1] + 1).min(prev[j - 1] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }

    let dist = prev[n];
    1.0 - (dist as f32 / max_len as f32)
}

fn jaccard_similarity(a: &FxHashSet<String>, b: &FxHashSet<String>) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let intersection = a.iter().filter(|t| b.contains(*t)).count();
    if intersection == 0 {
        return 0.0;
    }
    let union = a.len() + b.len() - intersection;
    intersection as f32 / union as f32
}

fn suggest_link_targets(
    src_idx: usize,
    raw_target: &str,
    paths: &[String],
    candidates: &[CandidateSuggestionEntry],
) -> Vec<LinkSuggestion> {
    let stripped = raw_target
        .split_once('#')
        .map_or(raw_target, |(left, _)| left)
        .trim()
        .replace('\\', "/");
    if stripped.is_empty() {
        return Vec::new();
    }

    let target_file = stripped.rsplit('/').next().unwrap_or(&stripped);
    let target_stem_slug = normalize_slug(target_file);
    let target_tokens = alnum_lower_tokens(target_file);
    let target_segments = normalized_path_segments(&stripped);
    let target_path_joined = target_segments.join("/");

    if target_stem_slug.is_empty() && target_path_joined.is_empty() {
        return Vec::new();
    }

    let mut scored: Vec<LinkSuggestion> = Vec::new();

    for (cand_idx, cand) in candidates.iter().enumerate() {
        if cand_idx == src_idx {
            continue;
        }

        let mut best: Option<(&'static str, f32)> = None;

        if !target_stem_slug.is_empty()
            && !cand.stem_slug.is_empty()
            && target_stem_slug == cand.stem_slug
        {
            best = Some(("normalized_slug", 0.98));
        } else if !target_stem_slug.is_empty() && cand.alias_slugs.contains(&target_stem_slug) {
            best = Some(("alias", 0.95));
        } else {
            let stem_lev = if !target_stem_slug.is_empty() && !cand.stem_slug.is_empty() {
                levenshtein_similarity(&target_stem_slug, &cand.stem_slug)
            } else {
                0.0
            };

            let path_lev = if target_segments.len() >= 2
                && cand.path_segments.len() >= target_segments.len()
            {
                let start = cand.path_segments.len() - target_segments.len();
                let cand_suffix = cand.path_segments[start..].join("/");
                levenshtein_similarity(&target_path_joined, &cand_suffix)
            } else {
                0.0
            };

            let best_lev = stem_lev.max(path_lev);
            let jaccard = jaccard_similarity(&target_tokens, &cand.stem_tokens);
            let fuzzy_score = (0.65 * best_lev + 0.35 * jaccard)
                .max(best_lev * 0.85)
                .max(jaccard * 0.80)
                .min(0.92);

            if fuzzy_score >= MIN_LINK_SUGGESTION_SCORE {
                best = Some(("fuzzy_title", fuzzy_score));
            }
        }

        if let Some((reason, score)) = best {
            scored.push(LinkSuggestion {
                rel_path: paths[cand_idx].clone(),
                reason: reason.to_string(),
                score,
            });
        }
    }

    scored.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.rel_path.cmp(&b.rel_path))
    });
    scored.truncate(MAX_LINK_SUGGESTIONS);
    scored
}

fn build_csr_unweighted(adj: &mut [Vec<u32>]) -> (Vec<usize>, Vec<u32>) {
    let n = adj.len();
    let mut row_ptr = Vec::with_capacity(n + 1);
    let mut col_idx = Vec::new();
    row_ptr.push(0);

    for neighbors in adj {
        neighbors.sort_unstable();
        neighbors.dedup();
        col_idx.extend_from_slice(neighbors);
        row_ptr.push(col_idx.len());
    }

    (row_ptr, col_idx)
}

fn build_csr_weighted(adj: Vec<FxHashMap<u32, f32>>) -> (Vec<usize>, Vec<u32>, Vec<f32>) {
    let n = adj.len();
    let mut row_ptr = Vec::with_capacity(n + 1);
    let mut col_idx = Vec::new();
    let mut weights = Vec::new();
    row_ptr.push(0);

    for map in adj {
        let mut pairs: Vec<(u32, f32)> = map
            .into_iter()
            .filter(|&(_, w)| w > 0.0 && w.is_finite())
            .collect();
        pairs.sort_by_key(|&(v, _)| v);

        let sum: f32 = pairs.iter().map(|&(_, w)| w).sum();
        if sum > 0.0 {
            for (v, w) in pairs {
                col_idx.push(v);
                weights.push(w / sum);
            }
        }
        row_ptr.push(col_idx.len());
    }

    (row_ptr, col_idx, weights)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    fn raw_link(target: &str, line: usize, source: LinkSource) -> GraphRawLink {
        GraphRawLink {
            target: target.to_string(),
            subpath: None,
            is_embed: false,
            is_markdown_link: false,
            line,
            context: format!("link to {target}"),
            source,
        }
    }

    fn doc(
        rel_path: &str,
        kind: DocKind,
        tags: &[&str],
        outlinks: Vec<GraphRawLink>,
    ) -> GraphDocInput {
        GraphDocInput {
            rel_path: rel_path.to_string(),
            kind,
            aliases: Vec::new(),
            tags: tags.iter().map(|s| s.to_string()).collect(),
            outlinks,
        }
    }

    #[test]
    fn resolves_links_with_obsidian_tie_breakers_and_relative_paths() {
        let docs = vec![
            doc("root.md", DocKind::Markdown, &[], vec![]),
            doc("a/b/source.md", DocKind::Markdown, &[], vec![]),
            doc("a/b/note.md", DocKind::Markdown, &[], vec![]),
            doc("a/note.md", DocKind::Markdown, &[], vec![]),
            doc("x/y/note.md", DocKind::Markdown, &[], vec![]),
            doc("a/b/CaseNote.md", DocKind::Markdown, &[], vec![]),
            doc("x/casenote.md", DocKind::Markdown, &[], vec![]),
            doc(
                "diagrams/arch.excalidraw.md",
                DocKind::Excalidraw,
                &[],
                vec![],
            ),
            doc("boards/roadmap.canvas", DocKind::Canvas, &[], vec![]),
            doc("views/tasks.base", DocKind::Base, &[], vec![]),
        ];

        let graph = VaultGraph::build(&docs);

        // Same-folder proximity wins over shallower/other folders.
        assert_eq!(
            graph.resolve_link("a/b/source.md", "note"),
            Some("a/b/note.md")
        );
        // Stripping #subpath works.
        assert_eq!(
            graph.resolve_link("a/b/source.md", "note#Heading"),
            Some("a/b/note.md")
        );
        // Exact case beats case-insensitive even from another folder.
        assert_eq!(
            graph.resolve_link("x/other.md", "CaseNote"),
            Some("a/b/CaseNote.md")
        );
        // Relative ./ and ../ resolution.
        assert_eq!(
            graph.resolve_link("a/b/source.md", "./note"),
            Some("a/b/note.md")
        );
        assert_eq!(
            graph.resolve_link("a/b/source.md", "../note"),
            Some("a/note.md")
        );
        // Cannot escape vault root with ../.
        assert_eq!(graph.resolve_link("a/b/source.md", "../../../note"), None);

        // Folder suffix matching.
        assert_eq!(graph.resolve_link("root.md", "y/note"), Some("x/y/note.md"));

        // Excalidraw stem + full filename for non-.md.
        assert_eq!(
            graph.resolve_link("root.md", "arch"),
            Some("diagrams/arch.excalidraw.md")
        );
        assert_eq!(
            graph.resolve_link("root.md", "arch.excalidraw"),
            Some("diagrams/arch.excalidraw.md")
        );
        assert_eq!(graph.resolve_link("root.md", "roadmap"), None);
        assert_eq!(
            graph.resolve_link("root.md", "roadmap.canvas"),
            Some("boards/roadmap.canvas")
        );
        assert_eq!(
            graph.resolve_link("root.md", "tasks.base"),
            Some("views/tasks.base")
        );
    }

    #[test]
    fn backlinks_outlinks_neighborhood_orphans_hubs_unresolved_and_shortest_path() {
        let docs = vec![
            doc(
                "index.md",
                DocKind::Markdown,
                &[],
                vec![
                    raw_link("alpha", 3, LinkSource::Body),
                    raw_link("missing", 4, LinkSource::Frontmatter("related".into())),
                ],
            ),
            doc(
                "alpha.md",
                DocKind::Markdown,
                &[],
                vec![raw_link("beta", 2, LinkSource::Body)],
            ),
            doc("beta.md", DocKind::Markdown, &[], vec![]),
            doc("orphan.md", DocKind::Markdown, &[], vec![]),
        ];

        let graph = VaultGraph::build(&docs);

        let bl = graph.backlinks("alpha.md").expect("backlinks");
        assert_eq!(bl.len(), 1);
        assert_eq!(bl[0].source_path, "index.md");

        let ol = graph.outlinks("index.md").expect("outlinks");
        assert_eq!(ol.len(), 2);
        assert_eq!(ol[0].resolved_path.as_deref(), Some("alpha.md"));
        assert_eq!(ol[1].resolved_path, None);

        assert_eq!(graph.orphans(), vec!["orphan.md".to_string()]);

        let hubs = graph.hubs(2);
        assert_eq!(hubs[0].rel_path, "alpha.md");
        assert_eq!(hubs[0].total_degree, 2);

        let unresolved = graph.unresolved();
        assert_eq!(unresolved.len(), 1);
        assert_eq!(unresolved[0].target, "missing");
        assert!(unresolved[0].suggestions.is_empty());

        let nh = graph.neighborhood("alpha.md", 1, 10).expect("neighborhood");
        assert_eq!(nh.nodes.len(), 3);
        assert_eq!(nh.edges.len(), 2);

        let path = graph
            .shortest_path("beta.md", "index.md")
            .expect("shortest_path")
            .expect("connected bidirectionally");
        assert_eq!(path, vec!["beta.md", "alpha.md", "index.md"]);

        let directed_none = graph
            .shortest_path_with_direction("beta.md", "index.md", false)
            .expect("directed");
        assert_eq!(directed_none, None);

        let err = graph.backlinks("nope.md").expect_err("missing doc");
        assert_eq!(err.code, ErrorCode::NotFound);
    }

    #[test]
    fn ppr_propagates_over_explicit_links_and_rare_shared_tags_only() {
        let mut docs = vec![
            doc(
                "seed.md",
                DocKind::Markdown,
                &["rare_topic", "common"],
                vec![raw_link("linked", 1, LinkSource::Body)],
            ),
            doc("linked.md", DocKind::Markdown, &[], vec![]),
            doc("rare_peer.md", DocKind::Markdown, &["rare_topic"], vec![]),
            doc("common_peer.md", DocKind::Markdown, &["common"], vec![]),
        ];
        // Add 6 more docs with "common" so its df = 8 > max(5, 10/20) = 5.
        for i in 0..6 {
            docs.push(doc(
                &format!("filler_{i}.md"),
                DocKind::Markdown,
                &["common"],
                vec![],
            ));
        }

        let graph = VaultGraph::build(&docs);
        let seed_id = graph.doc_id("seed.md").unwrap();
        let linked_id = graph.doc_id("linked.md").unwrap();
        let rare_id = graph.doc_id("rare_peer.md").unwrap();
        let common_id = graph.doc_id("common_peer.md").unwrap();

        let ppr = graph.personalized_pagerank(&[(seed_id, 1.0)], 20, 0.85);
        let map: FxHashMap<u32, f32> = ppr.into_iter().collect();

        let linked_score = map.get(&linked_id).copied().unwrap_or(0.0);
        let rare_score = map.get(&rare_id).copied().unwrap_or(0.0);
        let common_score = map.get(&common_id).copied().unwrap_or(0.0);

        assert!(linked_score > rare_score);
        assert!(rare_score > 0.0);
        assert_eq!(common_score, 0.0);

        // Serialization roundtrip preserves graph queries and PPR behavior.
        let serialized = serde_json::to_vec(&graph).expect("serialize graph");
        let restored: VaultGraph = serde_json::from_slice(&serialized).expect("deserialize graph");
        assert_eq!(restored.doc_id("seed.md"), Some(seed_id));
        assert_eq!(restored.doc_path(seed_id), Some("seed.md"));
        assert_eq!(
            restored.personalized_pagerank(&[(seed_id, 1.0)], 20, 0.85),
            restored.personalized_pagerank(&[(seed_id, 1.0)], 20, 0.85)
        );
    }

    #[test]
    fn unresolved_links_suggest_normalized_slug_alias_and_fuzzy_repairs() {
        let mut kv_doc = doc("Concepts/KV_Cache.md", DocKind::Markdown, &[], vec![]);
        kv_doc.aliases = vec!["Key Value Cache".to_string()];

        let mut attn_doc = doc("ML/Flash_Attention.md", DocKind::Markdown, &[], vec![]);
        attn_doc.aliases = vec!["IO-Aware Attention".to_string()];

        let docs = vec![
            doc(
                "index.md",
                DocKind::Markdown,
                &[],
                vec![
                    raw_link("KV Cache", 2, LinkSource::Body),
                    raw_link("IO Aware Attention", 3, LinkSource::Body),
                    raw_link("KV Cach", 4, LinkSource::Body),
                    raw_link("CompletelyUnrelatedTargetName", 5, LinkSource::Body),
                ],
            ),
            kv_doc,
            attn_doc,
            doc("Concepts/Prefix_Caching.md", DocKind::Markdown, &[], vec![]),
        ];

        let graph = VaultGraph::build(&docs);
        let unresolved = graph.unresolved();
        assert_eq!(unresolved.len(), 4);

        // Line 2: [[KV Cache]] -> Concepts/KV_Cache.md with normalized_slug (0.98)
        let kv_slug = &unresolved[0];
        assert_eq!(kv_slug.target, "KV Cache");
        assert!(!kv_slug.suggestions.is_empty());
        assert_eq!(kv_slug.suggestions[0].rel_path, "Concepts/KV_Cache.md");
        assert_eq!(kv_slug.suggestions[0].reason, "normalized_slug");
        assert!((kv_slug.suggestions[0].score - 0.98).abs() < 1e-6);

        // Line 3: [[IO Aware Attention]] -> ML/Flash_Attention.md with alias (0.95)
        let alias_match = &unresolved[1];
        assert_eq!(alias_match.target, "IO Aware Attention");
        assert!(!alias_match.suggestions.is_empty());
        assert_eq!(alias_match.suggestions[0].rel_path, "ML/Flash_Attention.md");
        assert_eq!(alias_match.suggestions[0].reason, "alias");
        assert!((alias_match.suggestions[0].score - 0.95).abs() < 1e-6);

        // Line 4: [[KV Cach]] -> Concepts/KV_Cache.md with fuzzy_title in 0.55..=0.92
        let fuzzy = &unresolved[2];
        assert_eq!(fuzzy.target, "KV Cach");
        assert!(!fuzzy.suggestions.is_empty());
        assert_eq!(fuzzy.suggestions[0].rel_path, "Concepts/KV_Cache.md");
        assert_eq!(fuzzy.suggestions[0].reason, "fuzzy_title");
        assert!(fuzzy.suggestions[0].score >= 0.55 && fuzzy.suggestions[0].score <= 0.92);

        // Line 5: completely unrelated target has no suggestions
        assert!(unresolved[3].suggestions.is_empty());
    }
}
