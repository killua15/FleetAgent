//! Putting an agent's memory together when it opens (spec 3): what each
//! documentation role of the project points at, read from its source, and the
//! agent's own notes — as one section of its instructions file.
//!
//! - "Team rules" and "Vocabulary" go in whole, up to [`BUDGET`] characters;
//!   what doesn't fit is listed instead, with a warning.
//! - "Feature context", "Tasks" and "Open decisions" go in as an index: a
//!   title and where to read it, which the agent does with its `docs_*` tools
//!   when it needs to (some of those documents are very long).
//! - Every document loaded whole leaves its revision in `memory_loads`, so
//!   `memory_status` and the prompt hook can say when one changed.
//!
//! Sources: the repository on disk, and Outline over its REST API (text and
//! revision). Any other docs server is MCP only — Hangar doesn't know which of
//! its tools returns a document — so its roles go in as an index.

use super::memory::{self, Note, RoleEntry};
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How much documentation goes in whole, in characters (about 10,000 tokens).
pub const BUDGET: usize = 40_000;
/// A document read in the last this many seconds is not read again.
const FRESH_SECS: i64 = 600;
/// A slow wiki must not hold a terminal: past this, the cached copy (or an
/// index entry) is used.
const TIMEOUT: Duration = Duration::from_secs(8);
/// The deepest the repo is walked for a pattern.
const MAX_DEPTH: usize = 6;
const SKIP_DIRS: &[&str] = &[".git", "node_modules", "target", "dist", "build", ".venv", "vendor", ".next"];

/// The roles loaded whole, then the ones given as an index, in the order the
/// agent meets them.
pub const WHOLE_ROLES: &[&str] = &["team_rules", "vocabulary"];
pub const INDEX_ROLES: &[&str] = &["feature_context", "tasks", "open_decisions"];

pub fn role_heading(role: &str) -> &'static str {
    match role {
        "team_rules" => "Team rules",
        "vocabulary" => "Vocabulary",
        "feature_context" => "Feature context — read what you need",
        "tasks" => "Tasks and dependencies — read the block of your task",
        "open_decisions" => "Open decisions — if one touches your work, ask the user; never settle it yourself",
        _ => "Other",
    }
}

/// A docs source as the loader needs it.
#[derive(Debug, Clone)]
pub struct Source {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub base_url: String,
    pub token: Option<String>,
}

/// One document a role points at.
#[derive(Debug, Clone, PartialEq)]
pub enum DocRef {
    Repo { path: String },
    Outline { source_id: String, id: String, title: String, url: String },
    /// Only a pointer: the agent reads it with its tools.
    Pointer { title: String, place: String },
}

impl DocRef {
    pub fn reference(&self, project_id: &str) -> String {
        match self {
            DocRef::Repo { path } => format!("repo:{project_id}:{path}"),
            DocRef::Outline { source_id, id, .. } => format!("outline:{source_id}:{id}"),
            DocRef::Pointer { place, .. } => format!("ref:{place}"),
        }
    }
}

/// A document's text and revision.
#[derive(Debug, Clone, PartialEq)]
pub struct Doc {
    pub title: String,
    pub body: String,
    pub revision: Option<String>,
    /// Where a person (or the agent's docs tools) finds it.
    pub place: String,
}

/// A node of an Outline collection tree: its path ("Collection/Parent/Doc").
#[derive(Debug, Clone, PartialEq)]
pub struct TreeDoc {
    pub path: String,
    pub id: String,
    pub title: String,
    pub url: String,
}

/// What the loader reads through, so it is tested without a network.
pub trait Reader {
    fn outline_doc(&self, source: &Source, id: &str) -> Result<Doc, String>;
    fn outline_tree(&self, source: &Source) -> Result<Vec<TreeDoc>, String>;
}

// ------------------------------------------------------------ matching

/// `*` matches within one segment, `**` any number of segments; case ignored.
pub fn glob_match(pattern: &str, path: &str) -> bool {
    fn seg(p: &str, s: &str) -> bool {
        let (p, s): (Vec<char>, Vec<char>) = (p.chars().collect(), s.chars().collect());
        fn go(p: &[char], s: &[char]) -> bool {
            match p.first() {
                None => s.is_empty(),
                Some('*') => (0..=s.len()).any(|i| go(&p[1..], &s[i..])),
                Some(c) => s.first().is_some_and(|d| d.eq_ignore_ascii_case(c) || d.to_lowercase().eq(c.to_lowercase())) && go(&p[1..], &s[1..]),
            }
        }
        go(&p, &s)
    }
    fn go(p: &[&str], s: &[&str]) -> bool {
        match p.first() {
            None => s.is_empty(),
            Some(&"**") => (0..=s.len()).any(|i| go(&p[1..], &s[i..])),
            Some(first) => s.first().is_some_and(|x| seg(first, x)) && go(&p[1..], &s[1..]),
        }
    }
    let p: Vec<&str> = pattern.trim_matches('/').split('/').filter(|x| !x.is_empty()).collect();
    let s: Vec<&str> = path.trim_matches('/').split('/').filter(|x| !x.is_empty()).collect();
    go(&p, &s)
}

fn is_glob(value: &str) -> bool {
    value.contains('*')
}

/// `https://docs.acme.com/doc/git-sJCUjFW3ed` → `sJCUjFW3ed`; an id stays.
pub fn outline_doc_id(value: &str) -> String {
    let v = value.trim().trim_end_matches('/');
    match v.rsplit_once("/doc/") {
        Some((_, slug)) => {
            let slug = slug.split(['?', '#', '/']).next().unwrap_or(slug);
            slug.rsplit_once('-').map(|(_, id)| id).unwrap_or(slug).to_string()
        }
        None => v.to_string(),
    }
}

/// Repo files under `root` whose relative path matches `pattern`. The walk
/// starts at the pattern's fixed part (`docs/designs` for `docs/designs/**`),
/// so a big repository isn't read from the top.
pub fn repo_glob(root: &Path, pattern: &str) -> Vec<String> {
    const MAX_MATCHES: usize = 200;
    const MAX_VISITED: usize = 20_000;
    fn walk(root: &Path, dir: &Path, depth: usize, pattern: &str, visited: &mut usize, out: &mut Vec<String>) {
        if depth > MAX_DEPTH || out.len() >= MAX_MATCHES || *visited >= MAX_VISITED {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            *visited += 1;
            let path = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if path.is_dir() {
                if !SKIP_DIRS.contains(&name.as_str()) {
                    walk(root, &path, depth + 1, pattern, visited, out);
                }
            } else if let Ok(rel) = path.strip_prefix(root) {
                let rel = rel.to_string_lossy().replace('\\', "/");
                if glob_match(pattern, &rel) && out.len() < MAX_MATCHES {
                    out.push(rel);
                }
            }
        }
    }
    let fixed: Vec<&str> = pattern.trim_matches('/').split('/').take_while(|seg| !is_glob(seg)).collect();
    let start = root.join(fixed.join("/"));
    if start.strip_prefix(root).map(|p| p.components().any(|c| matches!(c, std::path::Component::ParentDir))).unwrap_or(true) {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut visited = 0;
    walk(root, &start, fixed.len(), pattern, &mut visited, &mut out);
    out
}

fn is_text_doc(path: &str) -> bool {
    let lower = path.to_lowercase();
    [".md", ".mdx", ".txt", ".rst", ".adoc"].iter().any(|ext| lower.ends_with(ext))
}

/// The documents one role entry points at. Errors become a pointer, so the
/// agent still learns where to look.
pub fn resolve(entry: &RoleEntry, repo: Option<&Path>, sources: &[Source], reader: &dyn Reader) -> Vec<DocRef> {
    let pointer = |why: Option<String>| {
        let place = match &why {
            Some(w) => format!("{} ({w})", entry.value),
            None => entry.value.clone(),
        };
        vec![DocRef::Pointer { title: if entry.label.is_empty() { entry.value.clone() } else { entry.label.clone() }, place }]
    };
    match &entry.source_id {
        None => {
            let Some(repo) = repo else { return pointer(Some("no repository".into())) };
            match entry.kind.as_str() {
                "path" if is_glob(&entry.value) => repo_glob(repo, &entry.value).into_iter().filter(|p| is_text_doc(p)).map(|path| DocRef::Repo { path }).collect(),
                "path" => {
                    let full = repo.join(&entry.value);
                    if full.is_dir() {
                        repo_glob(repo, &format!("{}/**/*", entry.value.trim_end_matches('/'))).into_iter().filter(|p| is_text_doc(p)).map(|path| DocRef::Repo { path }).collect()
                    } else {
                        vec![DocRef::Repo { path: entry.value.trim_start_matches("./").to_string() }]
                    }
                }
                _ => pointer(None),
            }
        }
        Some(source_id) => {
            let Some(source) = sources.iter().find(|s| &s.id == source_id) else { return pointer(Some("source no longer connected".into())) };
            if source.kind != "outline" {
                return vec![DocRef::Pointer {
                    title: if entry.label.is_empty() { entry.value.clone() } else { entry.label.clone() },
                    place: format!("{} in «{}» (read it with your docs_* tools)", entry.value, source.label),
                }];
            }
            match entry.kind.as_str() {
                "doc" => {
                    let id = outline_doc_id(&entry.value);
                    vec![DocRef::Outline { source_id: source.id.clone(), id, title: entry.label.clone(), url: String::new() }]
                }
                "collection" | "pattern" => match reader.outline_tree(source) {
                    Ok(tree) => {
                        let pattern = if entry.kind == "collection" { format!("{}/**", entry.value.trim_end_matches('/')) } else { entry.value.clone() };
                        tree.into_iter()
                            .filter(|d| glob_match(&pattern, &d.path))
                            .map(|d| DocRef::Outline { source_id: source.id.clone(), id: d.id, title: d.title, url: d.url })
                            .collect()
                    }
                    Err(e) => pointer(Some(e)),
                },
                _ => pointer(None),
            }
        }
    }
}

// ------------------------------------------------------------ reading

fn hash(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().take(6).map(|b| format!("{b:02x}")).collect()
}

/// Where read documents are kept: the database, locked only for the moment
/// of each read or write, never during a network call.
pub trait Store {
    fn get(&self, reference: &str) -> Option<(Doc, String)>;
    fn put(&self, reference: &str, doc: &Doc);
}

impl Store for Connection {
    fn get(&self, reference: &str) -> Option<(Doc, String)> {
        cached(self, reference)
    }
    fn put(&self, reference: &str, doc: &Doc) {
        store(self, reference, doc)
    }
}

impl Store for crate::db::DbConnection {
    fn get(&self, reference: &str) -> Option<(Doc, String)> {
        self.0.lock().ok().and_then(|c| cached(&c, reference))
    }
    fn put(&self, reference: &str, doc: &Doc) {
        if let Ok(c) = self.0.lock() {
            store(&c, reference, doc)
        }
    }
}

fn cached(conn: &Connection, reference: &str) -> Option<(Doc, String)> {
    conn.query_row("SELECT title, body, revision, fetched_at FROM memory_docs WHERE reference = ?1", params![reference], |r| {
        Ok((Doc { title: r.get(0)?, body: r.get(1)?, revision: r.get(2)?, place: String::new() }, r.get::<_, String>(3)?))
    })
    .optional()
    .ok()
    .flatten()
}

fn store(conn: &Connection, reference: &str, doc: &Doc) {
    let _ = conn.execute(
        "INSERT INTO memory_docs (reference, title, body, revision, fetched_at) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(reference) DO UPDATE SET title = excluded.title, body = excluded.body, revision = excluded.revision, fetched_at = excluded.fetched_at",
        params![reference, doc.title, doc.body, doc.revision, chrono::Utc::now().to_rfc3339()],
    );
}

fn fresh(fetched_at: &str) -> bool {
    chrono::DateTime::parse_from_rfc3339(fetched_at).is_ok_and(|t| (chrono::Utc::now() - t.with_timezone(&chrono::Utc)).num_seconds() < FRESH_SECS)
}

/// A document's text, from the repo or its source; a recent copy is reused,
/// and an old one stands in when the source can't be reached. `force` skips
/// the recent copy (to see whether it changed).
pub fn read(conn: Option<&dyn Store>, project_id: &str, doc: &DocRef, repo: Option<&Path>, sources: &[Source], reader: &dyn Reader, force: bool) -> Result<Doc, String> {
    match doc {
        DocRef::Repo { path } => {
            let repo = repo.ok_or("no repository")?;
            let body = std::fs::read_to_string(repo.join(path)).map_err(|e| format!("could not read {path}: {e}"))?;
            Ok(Doc { title: path.clone(), revision: Some(hash(&body)), body, place: format!("{path} in the repository") })
        }
        DocRef::Outline { source_id, id, title, url } => {
            let reference = doc.reference(project_id);
            let previous = conn.and_then(|c| c.get(&reference));
            if let (false, Some((doc, at))) = (force, previous.as_ref()) {
                if fresh(at) {
                    return Ok(Doc { place: place_of(sources, source_id, url, id), ..doc.clone() });
                }
            }
            let source = sources.iter().find(|s| &s.id == source_id).ok_or("source no longer connected")?;
            match reader.outline_doc(source, id) {
                Ok(mut got) => {
                    if got.title.is_empty() {
                        got.title = title.clone();
                    }
                    if let Some(c) = conn {
                        c.put(&reference, &got);
                    }
                    if got.place.is_empty() {
                        got.place = place_of(sources, source_id, url, id);
                    }
                    Ok(got)
                }
                Err(e) => match previous {
                    Some((doc, at)) => Ok(Doc { place: format!("{} (copy from {at}: {e})", place_of(sources, source_id, url, id)), ..doc }),
                    None => Err(e),
                },
            }
        }
        DocRef::Pointer { .. } => Err("only a pointer".to_string()),
    }
}

fn place_of(sources: &[Source], source_id: &str, url: &str, id: &str) -> String {
    let source = sources.iter().find(|s| s.id == source_id);
    let label = source.map(|s| s.label.as_str()).unwrap_or("docs");
    let link = if url.starts_with("http") {
        url.to_string()
    } else if !url.is_empty() {
        format!("{}{url}", source.map(|s| s.base_url.trim_end_matches('/')).unwrap_or(""))
    } else {
        format!("document id {id}")
    };
    format!("«{label}» · {link}")
}

fn index_line(doc: &DocRef, sources: &[Source]) -> String {
    match doc {
        DocRef::Repo { path } => format!("- {path} (in the repository)"),
        DocRef::Outline { source_id, id, title, url } => {
            let name = if title.is_empty() { id.as_str() } else { title.as_str() };
            format!("- {name} — {} · id `{id}`", place_of(sources, source_id, url, id))
        }
        DocRef::Pointer { title, place } => {
            if title == place {
                format!("- {place}")
            } else {
                format!("- {title} — {place}")
            }
        }
    }
}

// ------------------------------------------------------------ composing

/// What went into the section: its text and the revisions loaded.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Recall {
    pub text: String,
    pub loads: Vec<Load>,
    /// Documents that didn't fit and went in as an index.
    pub over_budget: Vec<String>,
    pub chars: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Load {
    pub reference: String,
    pub title: String,
    pub revision: Option<String>,
}

/// The input: everything read from the database before any network call.
pub struct Inputs {
    pub project_id: Option<String>,
    pub repo: Option<PathBuf>,
    pub roles: Vec<RoleEntry>,
    pub sources: Vec<Source>,
    pub notes: Vec<Note>,
    /// The board card the agent works (spec 4): layer 5.
    pub card: Option<CardMemory>,
}

/// What the memory needs of a card: its task and the feature it belongs to.
#[derive(Debug, Clone, Default)]
pub struct CardMemory {
    pub key: String,
    pub title: String,
    pub url: String,
    pub feature: Option<super::cards::FeatureLink>,
}

/// An entry narrowed to one feature: `Features/FT-*/CONTEXT` becomes
/// `Features/FT-0003 Routes/CONTEXT` when the feature came from the pattern
/// `Features/FT-*` of the same source.
pub fn narrow(entry: &RoleEntry, feature: &super::cards::FeatureLink) -> RoleEntry {
    if entry.source_id != feature.source_id || entry.kind != "pattern" && entry.kind != "path" {
        return entry.clone();
    }
    let value = if entry.value == feature.pattern {
        feature.path.clone()
    } else if let Some(rest) = entry.value.strip_prefix(&format!("{}/", feature.pattern)) {
        format!("{}/{rest}", feature.path)
    } else {
        return entry.clone();
    };
    RoleEntry { value, ..entry.clone() }
}

/// The section of a markdown document about one task: the heading that names
/// its key (or, failing that, its title), down to the next heading of the
/// same level or higher. Capped.
pub fn task_block(markdown: &str, key: &str, title: &str) -> Option<String> {
    const CAP: usize = 8_000;
    let lines: Vec<&str> = markdown.lines().collect();
    let level = |l: &str| l.trim_start().chars().take_while(|c| *c == '#').count();
    let names = |l: &str, needle: &str| !needle.trim().is_empty() && l.to_lowercase().contains(&needle.trim().to_lowercase());
    let short_title: String = title.chars().take(40).collect();
    let start = [key, title, short_title.as_str()]
        .iter()
        .find_map(|needle| lines.iter().position(|l| level(l) > 0 && names(l, needle)))?;
    let lvl = level(lines[start]);
    let end = lines.iter().enumerate().skip(start + 1).find(|(_, l)| (1..=lvl).contains(&level(l))).map(|(i, _)| i).unwrap_or(lines.len());
    let block = lines[start..end].join("\n");
    Some(if block.chars().count() > CAP { format!("{}…", block.chars().take(CAP).collect::<String>()) } else { block })
}

/// The features a card can belong to, from the "feature context" role.
pub fn feature_options(entries: &[RoleEntry], repo: Option<&Path>, sources: &[Source], reader: &dyn Reader) -> Vec<super::cards::FeatureLink> {
    let mut out = Vec::new();
    for entry in entries.iter().filter(|e| e.role == "feature_context") {
        match (&entry.source_id, entry.kind.as_str()) {
            (Some(sid), "pattern" | "collection") => {
                let Some(source) = sources.iter().find(|s| &s.id == sid && s.kind == "outline") else { continue };
                let Ok(tree) = reader.outline_tree(source) else { continue };
                let pattern = if entry.kind == "collection" { format!("{}/*", entry.value.trim_end_matches('/')) } else { entry.value.clone() };
                for d in tree.into_iter().filter(|d| glob_match(&pattern, &d.path)) {
                    out.push(super::cards::FeatureLink { source_id: Some(sid.clone()), pattern: pattern.clone(), path: d.path, title: d.title });
                }
            }
            (None, "path") if is_glob(&entry.value) => {
                let Some(repo) = repo else { continue };
                for path in repo_glob(repo, &entry.value).into_iter().filter(|p| is_text_doc(p)) {
                    out.push(super::cards::FeatureLink { source_id: None, pattern: entry.value.clone(), path: path.clone(), title: path });
                }
            }
            _ => {}
        }
    }
    out
}

const PREAMBLE: &str = "# Your memory

The team's documentation below is the source of truth. It wins over your notes and over what you assume: if one of your notes contradicts it, follow the documentation, tell the user, and drop the note with `forget_note`. You never write to the documentation. When something decided at work should be recorded there, call `propose_decision` with the text and where it would go: the user decides. Until it is in the documentation, it doesn't exist for you.";

/// Builds the memory section. `conn` caches what was read (and is optional so
/// it is tested on its own).
pub fn compose(inputs: &Inputs, reader: &dyn Reader, conn: Option<&dyn Store>) -> Recall {
    let pid = inputs.project_id.as_deref().unwrap_or("global");
    let repo = inputs.repo.as_deref();
    // With a card's feature, the patterns of that feature's source point at
    // that feature only.
    let narrowed: Vec<RoleEntry> = match inputs.card.as_ref().and_then(|c| c.feature.as_ref()) {
        Some(feature) => inputs.roles.iter().map(|e| narrow(e, feature)).collect(),
        None => inputs.roles.clone(),
    };
    let roles = &narrowed;
    let mut out = Recall::default();
    let mut sections: Vec<String> = Vec::new();
    let mut used = 0usize;

    // A repository that only has AGENTS.md: Claude Code reads CLAUDE.md on its
    // own, but not that one.
    let mut whole: Vec<(&str, DocRef)> = Vec::new();
    if let Some(repo) = repo {
        if !repo.join("CLAUDE.md").exists() && repo.join("AGENTS.md").is_file() {
            whole.push(("project", DocRef::Repo { path: "AGENTS.md".into() }));
        }
    }
    for role in WHOLE_ROLES {
        for entry in roles.iter().filter(|e| &e.role == role) {
            for doc in resolve(entry, repo, &inputs.sources, reader) {
                whole.push((role, doc));
            }
        }
    }
    let mut by_role: Vec<(&str, Vec<String>, Vec<String>)> = Vec::new();
    for (role, doc) in whole {
        if by_role.last().map(|(r, _, _)| *r) != Some(role) {
            by_role.push((role, Vec::new(), Vec::new()));
        }
        let slot = by_role.last_mut().expect("pushed");
        if let DocRef::Pointer { .. } = doc {
            slot.2.push(index_line(&doc, &inputs.sources));
            continue;
        }
        match read(conn, pid, &doc, repo, &inputs.sources, reader, false) {
            Ok(got) => {
                let size = got.body.chars().count();
                if used + size > BUDGET {
                    out.over_budget.push(got.title.clone());
                    slot.2.push(index_line(&doc, &inputs.sources));
                    continue;
                }
                used += size;
                out.loads.push(Load { reference: doc.reference(pid), title: got.title.clone(), revision: got.revision.clone() });
                slot.1.push(format!("### {}\n_{}_\n\n<document>\n{}\n</document>", got.title, got.place, got.body.trim()));
            }
            Err(e) => slot.2.push(format!("{} (couldn't read it: {e})", index_line(&doc, &inputs.sources))),
        }
    }
    for (role, bodies, index) in by_role {
        let heading = if role == "project" { "The repository's AGENTS.md" } else { role_heading(role) };
        let mut s = format!("## {heading}");
        for b in bodies {
            s.push_str(&format!("\n\n{b}"));
        }
        if !index.is_empty() {
            s.push_str(&format!("\n\nRead these with your tools when you need them:\n{}", index.join("\n")));
        }
        sections.push(s);
    }
    if let Some(card) = &inputs.card {
        sections.push(task_section(card, roles, repo, &inputs.sources, reader, conn, pid));
    }
    for role in INDEX_ROLES {
        let lines: Vec<String> = roles
            .iter()
            .filter(|e| &e.role == role)
            .flat_map(|e| resolve(e, repo, &inputs.sources, reader))
            .map(|d| index_line(&d, &inputs.sources))
            .collect();
        if !lines.is_empty() {
            sections.push(format!("## {}\n\n{}", role_heading(role), lines.join("\n")));
        }
    }
    if !out.over_budget.is_empty() {
        sections.push(format!(
            "Not everything fitted: {} went in as a pointer instead (the whole-text budget is {BUDGET} characters). Read them when they matter.",
            out.over_budget.join(", ")
        ));
    }
    sections.push(notes_section(&inputs.notes, inputs.project_id.as_deref()));
    if !out.loads.is_empty() {
        let revs: Vec<String> = out.loads.iter().map(|l| format!("{} @ {}", l.title, l.revision.as_deref().unwrap_or("?"))).collect();
        sections.push(format!("Loaded revisions: {}. `memory_status` says whether any changed since.", revs.join(" · ")));
    }
    out.chars = used;
    out.text = format!("{PREAMBLE}\n\n{}", sections.join("\n\n"));
    out
}

/// Layer 5: the card's task, its block in the tasks document, its feature.
fn task_section(card: &CardMemory, roles: &[RoleEntry], repo: Option<&Path>, sources: &[Source], reader: &dyn Reader, conn: Option<&dyn Store>, pid: &str) -> String {
    let mut s = format!(
        "## Your task\n\n{} — {}\n{}\nThe brief is in `.hangar/task-{}.md` in your worktree.",
        card.key,
        card.title,
        card.url,
        crate::task_sources::sanitize_ref(&card.key)
    );
    if let Some(f) = &card.feature {
        s.push_str(&format!("\nIt belongs to the feature «{}».", f.title));
    }
    for entry in roles.iter().filter(|e| e.role == "tasks") {
        for doc in resolve(entry, repo, sources, reader) {
            if let DocRef::Pointer { .. } = doc {
                continue;
            }
            if let Ok(got) = read(conn, pid, &doc, repo, sources, reader, false) {
                if let Some(block) = task_block(&got.body, &card.key, &card.title) {
                    s.push_str(&format!("\n\nIts block in «{}» ({}):\n\n<document>\n{block}\n</document>", got.title, got.place));
                    return s;
                }
            }
        }
    }
    s
}

fn notes_section(notes: &[Note], project_id: Option<&str>) -> String {
    let project: Vec<&Note> = notes.iter().filter(|n| n.project_id.is_some() && n.project_id.as_deref() == project_id).collect();
    let general: Vec<&Note> = notes.iter().filter(|n| n.project_id.is_none()).collect();
    let mut s = String::from("## Your notes\n\nSave what you learn at work and will need again with `remember` (this project, or general); drop one that no longer helps with `forget_note`. Keep each short.");
    let line = |n: &&Note| format!("- [{}] {}", &n.id[..8.min(n.id.len())], n.text.replace('\n', " "));
    if project.is_empty() && general.is_empty() {
        s.push_str("\n\nNone yet.");
    }
    if !project.is_empty() {
        s.push_str(&format!("\n\n### In this project\n{}", project.iter().map(line).collect::<Vec<_>>().join("\n")));
    }
    if !general.is_empty() {
        s.push_str(&format!("\n\n### General\n{}", general.iter().map(line).collect::<Vec<_>>().join("\n")));
    }
    s
}

/// Records what a terminal loaded.
pub fn record_loads(conn: &Connection, terminal_id: &str, loads: &[Load]) {
    let now = chrono::Utc::now().to_rfc3339();
    for load in loads {
        let _ = conn.execute(
            "INSERT OR REPLACE INTO memory_loads (terminal_id, reference, title, revision, loaded_at, told_at) VALUES (?1, ?2, ?3, ?4, ?5, NULL)",
            params![terminal_id, load.reference, load.title, load.revision, now],
        );
    }
}

/// The input for `project_id`, read under the database lock.
pub fn inputs(conn: &Connection, agent_id: &str, project_id: Option<&str>, repo: Option<PathBuf>) -> Inputs {
    let roles = project_id.and_then(|p| memory::roles(conn, p).ok()).unwrap_or_default();
    let sources = if roles.iter().any(|r| r.source_id.is_some()) { sources(conn) } else { Vec::new() };
    Inputs { project_id: project_id.map(str::to_string), repo, roles, sources, notes: memory::notes_for(conn, agent_id, project_id).unwrap_or_default(), card: None }
}

/// Every connected docs source, with its token.
pub fn sources(conn: &Connection) -> Vec<Source> {
    let Ok(mut stmt) = conn.prepare("SELECT id, kind, label, base_url, credential_ref FROM knowledge_sources ORDER BY created_at") else { return Vec::new() };
    let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, Option<String>>(4)?))) else {
        return Vec::new();
    };
    rows.filter_map(Result::ok)
        .map(|(id, kind, label, base_url, cred)| Source { id, kind, label, base_url, token: cred.and_then(|r| crate::credential_vault::get(&r).ok()) })
        .collect()
}

// ------------------------------------------------------------ changes

/// A loaded document that changed since.
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub reference: String,
    pub title: String,
    pub loaded: Option<String>,
    pub now: Option<String>,
}

/// Rebuilds a reference into the document it names.
pub fn doc_from_reference(reference: &str) -> Option<DocRef> {
    let mut parts = reference.splitn(3, ':');
    match (parts.next()?, parts.next()?, parts.next()?) {
        ("repo", _project, path) => Some(DocRef::Repo { path: path.to_string() }),
        ("outline", source, id) => Some(DocRef::Outline { source_id: source.to_string(), id: id.to_string(), title: String::new(), url: String::new() }),
        _ => None,
    }
}

/// Compares the revisions a terminal loaded with the current ones.
pub fn changes(loads: &[Load], project_id: &str, repo: Option<&Path>, sources: &[Source], reader: &dyn Reader, conn: Option<&dyn Store>) -> (Vec<Change>, Vec<String>) {
    let mut changed = Vec::new();
    let mut unreadable = Vec::new();
    for load in loads {
        let Some(doc) = doc_from_reference(&load.reference) else { continue };
        match read(conn, project_id, &doc, repo, sources, reader, true) {
            Ok(now) if now.revision != load.revision => {
                changed.push(Change { reference: load.reference.clone(), title: load.title.clone(), loaded: load.revision.clone(), now: now.revision })
            }
            Ok(_) => {}
            Err(e) => unreadable.push(format!("{}: {e}", load.title)),
        }
    }
    (changed, unreadable)
}

pub fn loads_of(conn: &Connection, terminal_id: &str, untold_only: bool) -> Vec<Load> {
    let sql = if untold_only {
        "SELECT reference, title, revision FROM memory_loads WHERE terminal_id = ?1 AND told_at IS NULL ORDER BY loaded_at"
    } else {
        "SELECT reference, title, revision FROM memory_loads WHERE terminal_id = ?1 ORDER BY loaded_at"
    };
    let Ok(mut stmt) = conn.prepare(sql) else { return Vec::new() };
    let Ok(rows) = stmt.query_map(params![terminal_id], |r| Ok(Load { reference: r.get(0)?, title: r.get(1)?, revision: r.get(2)? })) else { return Vec::new() };
    rows.filter_map(Result::ok).collect()
}

/// After the agent was told about a change: don't tell it again.
pub fn mark_told(conn: &Connection, terminal_id: &str, references: &[String]) {
    let now = chrono::Utc::now().to_rfc3339();
    for r in references {
        let _ = conn.execute("UPDATE memory_loads SET told_at = ?3 WHERE terminal_id = ?1 AND reference = ?2", params![terminal_id, r, now]);
    }
}

pub fn forget_terminal(conn: &Connection, terminal_id: &str) {
    let _ = conn.execute("DELETE FROM memory_loads WHERE terminal_id = ?1", params![terminal_id]);
}

pub fn describe_changes(changed: &[Change]) -> String {
    let list: Vec<String> = changed.iter().map(|c| format!("- {} (was {}, now {})", c.title, c.loaded.as_deref().unwrap_or("?"), c.now.as_deref().unwrap_or("?"))).collect();
    format!(
        "Hangar: documentation you loaded at start changed since:\n{}\nRe-read what changed with your docs tools (or from the repository) and check whether it affects what you're doing before you go on.",
        list.join("\n")
    )
}

// ------------------------------------------------------------ Outline

/// Outline over its REST API.
pub struct OutlineReader;

fn outline_post(source: &Source, method: &str, body: serde_json::Value) -> Result<serde_json::Value, String> {
    let token = source.token.as_deref().ok_or_else(|| format!("«{}» has no key in the keychain", source.label))?;
    let client = reqwest::blocking::Client::builder().timeout(TIMEOUT).build().map_err(|e| e.to_string())?;
    let response = client
        .post(format!("{}/api/{method}", source.base_url.trim_end_matches('/')))
        .bearer_auth(token)
        .json(&body)
        .send()
        .map_err(|e| if e.is_timeout() { format!("«{}» didn't answer in time", source.label) } else { format!("«{}» unreachable: {e}", source.label) })?;
    let status = response.status();
    let text = response.text().unwrap_or_default();
    if !status.is_success() {
        return Err(format!("«{}» answered {} to {method}", source.label, status.as_u16()));
    }
    serde_json::from_str(&text).map_err(|e| format!("unreadable answer from «{}»: {e}", source.label))
}

pub fn parse_outline_doc(json: &serde_json::Value, base: &str) -> Result<Doc, String> {
    let data = json.get("data").ok_or("no document in the answer")?;
    let title = data.get("title").and_then(|v| v.as_str()).unwrap_or_default().to_string();
    let body = data.get("text").and_then(|v| v.as_str()).ok_or("the document has no text")?.to_string();
    let revision = data
        .get("revision")
        .and_then(|v| v.as_i64().map(|n| n.to_string()).or_else(|| v.as_f64().map(|n| format!("{n}"))).or_else(|| v.as_str().map(str::to_string)))
        .or_else(|| data.get("updatedAt").and_then(|v| v.as_str()).map(str::to_string));
    // `path` replaces the deprecated `url` in Outline's API.
    let url = data.get("path").or_else(|| data.get("url")).and_then(|v| v.as_str()).unwrap_or_default();
    let place = if url.is_empty() { String::new() } else if url.starts_with("http") { url.to_string() } else { format!("{}{url}", base.trim_end_matches('/')) };
    Ok(Doc { title, body, revision, place })
}

/// Flattens `collections.documents` (a tree of `{id, title, url, children}`).
pub fn flatten_tree(collection: &str, nodes: &serde_json::Value, out: &mut Vec<TreeDoc>) {
    fn go(prefix: &str, nodes: &serde_json::Value, out: &mut Vec<TreeDoc>) {
        for node in nodes.as_array().into_iter().flatten() {
            let title = node.get("title").and_then(|v| v.as_str()).unwrap_or_default();
            let id = node.get("id").and_then(|v| v.as_str()).unwrap_or_default();
            if id.is_empty() {
                continue;
            }
            let path = format!("{prefix}/{}", title.replace('/', "∕"));
            out.push(TreeDoc { path: path.clone(), id: id.to_string(), title: title.to_string(), url: node.get("url").and_then(|v| v.as_str()).unwrap_or_default().to_string() });
            if let Some(children) = node.get("children") {
                go(&path, children, out);
            }
        }
    }
    go(&collection.replace('/', "∕"), nodes, out);
}

impl Reader for OutlineReader {
    fn outline_doc(&self, source: &Source, id: &str) -> Result<Doc, String> {
        parse_outline_doc(&outline_post(source, "documents.info", serde_json::json!({ "id": id }))?, &source.base_url)
    }

    fn outline_tree(&self, source: &Source) -> Result<Vec<TreeDoc>, String> {
        use std::collections::HashMap;
        use std::sync::Mutex;
        type Trees = HashMap<String, (std::time::Instant, Vec<TreeDoc>)>;
        static CACHE: Mutex<Option<Trees>> = Mutex::new(None);
        if let Ok(guard) = CACHE.lock() {
            if let Some((at, tree)) = guard.as_ref().and_then(|m| m.get(&source.id)) {
                if at.elapsed().as_secs() < FRESH_SECS as u64 {
                    return Ok(tree.clone());
                }
            }
        }
        let mut tree = Vec::new();
        let mut offset = 0;
        loop {
            let page = outline_post(source, "collections.list", serde_json::json!({ "limit": 100, "offset": offset }))?;
            let cols = page.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default();
            for col in &cols {
                let (Some(id), Some(name)) = (col.get("id").and_then(|v| v.as_str()), col.get("name").and_then(|v| v.as_str())) else { continue };
                let docs = outline_post(source, "collections.documents", serde_json::json!({ "id": id }))?;
                flatten_tree(name, docs.get("data").unwrap_or(&serde_json::Value::Null), &mut tree);
            }
            if cols.len() < 100 {
                break;
            }
            offset += 100;
        }
        if let Ok(mut guard) = CACHE.lock() {
            guard.get_or_insert_with(HashMap::new).insert(source.id.clone(), (std::time::Instant::now(), tree.clone()));
        }
        Ok(tree)
    }
}

// ------------------------------------------------------------ proposing

fn norm(title: &str) -> String {
    title.trim().to_lowercase().replace(['_', ' '], "-")
}

fn any_of(title: &str, names: &[&str]) -> bool {
    let t = norm(title);
    names.iter().any(|n| t == *n || t.starts_with(&format!("{n}-")) || t.ends_with(&format!("-{n}")))
}

const RULES_NAMES: &[&str] = &["processes", "process", "processos", "procesos", "guidelines", "contributing", "how-we-work", "engineering", "handbook", "conventions"];
const VOCAB_NAMES: &[&str] = &["context", "glossary", "glossario", "glossário", "glosario", "vocabulary", "vocabulario", "vocabulário", "terms"];
const TASKS_NAMES: &[&str] = &["tasks", "tareas", "tarefas", "todo", "backlog"];
const DECISION_NAMES: &[&str] = &["review", "open-questions", "questions", "decisions", "decisoes", "decisões", "decisiones"];
const FEATURE_NAMES: &[&str] = &["features", "feature", "epics", "épicas", "epicas", "funcionalidades", "projects", "projetos", "proyectos"];

/// `FT-0001 Routes` → `FT-`, when titles start with a code like that.
fn code_prefix(title: &str) -> Option<String> {
    let t = title.trim();
    let letters: String = t.chars().take_while(|c| c.is_ascii_uppercase()).collect();
    let rest = &t[letters.len()..];
    let digits = rest.strip_prefix('-').map(|r| r.chars().take_while(|c| c.is_ascii_digit()).count()).unwrap_or(0);
    (letters.len() >= 2 && letters.len() <= 6 && digits > 0).then(|| format!("{letters}-"))
}

fn proposal(role: &str, source_id: Option<&str>, kind: &str, value: &str, label: &str) -> RoleEntry {
    RoleEntry { id: None, role: role.into(), source_id: source_id.map(str::to_string), kind: kind.into(), value: value.into(), label: label.into() }
}

/// What Hangar suggests each role is, from names only (no model, no text
/// read): a draft for the user to correct and confirm.
pub fn propose(repo: Option<&Path>, sources: &[Source], reader: &dyn Reader) -> (Vec<RoleEntry>, Vec<String>) {
    let mut out = Vec::new();
    let mut notes = Vec::new();
    if let Some(repo) = repo {
        for (role, candidates) in [
            ("team_rules", &["CONTRIBUTING.md", "docs/CONTRIBUTING.md", ".github/CONTRIBUTING.md", "docs/process.md", "docs/guidelines.md"][..]),
            ("vocabulary", &["GLOSSARY.md", "docs/GLOSSARY.md", "docs/glossary.md", "CONTEXT.md", "docs/CONTEXT.md"][..]),
            ("open_decisions", &["OPEN-QUESTIONS.md", "docs/OPEN-QUESTIONS.md", "docs/open-questions.md"][..]),
        ] {
            if let Some(found) = candidates.iter().find(|c| repo.join(c).is_file()) {
                out.push(proposal(role, None, "path", found, found));
            }
        }
        for dir in ["docs/designs", "docs/design", "docs/specs", "docs/rfcs", "docs/features"] {
            if repo.join(dir).is_dir() {
                out.push(proposal("feature_context", None, "path", &format!("{dir}/**"), dir));
            }
        }
    }
    for source in sources {
        if source.kind != "outline" {
            continue;
        }
        let tree = match reader.outline_tree(source) {
            Ok(t) => t,
            Err(e) => {
                notes.push(format!("«{}»: {e}", source.label));
                continue;
            }
        };
        let children = |path: &str| -> Vec<&TreeDoc> {
            tree.iter().filter(|d| d.path.rsplit_once('/').map(|(parent, _)| parent) == Some(path)).collect()
        };
        let mut parents: Vec<String> = tree.iter().map(|d| d.path.clone()).collect();
        parents.extend(tree.iter().filter_map(|d| d.path.split('/').next().map(str::to_string)));
        parents.sort();
        parents.dedup();
        let title_of = |path: &str| path.rsplit('/').next().unwrap_or(path).to_string();
        for parent in &parents {
            let kids = children(parent);
            let title = title_of(parent);
            // Rules: a folder named like "Processes", loaded child by child.
            if any_of(&title, RULES_NAMES) && !kids.is_empty() {
                out.push(proposal("team_rules", Some(&source.id), "pattern", &format!("{parent}/*"), &format!("{} › {title}", source.label)));
            }
            // Features: children with a code ("FT-0001 …"), or a folder named
            // like "Features".
            let coded: Vec<String> = kids.iter().filter_map(|k| code_prefix(&k.title)).collect();
            let prefix = coded.first().filter(|p| coded.iter().filter(|c| c == p).count() * 2 >= kids.len().max(1)).cloned();
            let features = match (&prefix, any_of(&title, FEATURE_NAMES) && !kids.is_empty()) {
                (Some(p), _) => Some(format!("{parent}/{p}*")),
                (None, true) => Some(format!("{parent}/*")),
                _ => None,
            };
            if let Some(pattern) = features {
                out.push(proposal("feature_context", Some(&source.id), "pattern", &pattern, &format!("{} › {title}", source.label)));
                // Inside each feature, documents named like a role.
                let mut seen: Vec<(String, String)> = Vec::new();
                for feature in tree.iter().filter(|d| glob_match(&pattern, &d.path)) {
                    for doc in children(&feature.path) {
                        let role = if any_of(&doc.title, VOCAB_NAMES) {
                            "vocabulary"
                        } else if any_of(&doc.title, TASKS_NAMES) {
                            "tasks"
                        } else if any_of(&doc.title, DECISION_NAMES) {
                            "open_decisions"
                        } else {
                            continue;
                        };
                        let value = format!("{pattern}/{}", doc.title);
                        if !seen.iter().any(|(r, v)| r == role && v == &value) {
                            seen.push((role.to_string(), value.clone()));
                            out.push(proposal(role, Some(&source.id), "pattern", &value, &format!("{} › {}", source.label, doc.title)));
                        }
                    }
                }
            }
        }
    }
    (out, notes)
}

/// The docs sources a project's agents get (all-projects ones and those
/// linked to it).
pub fn sources_for_project(conn: &Connection, project_id: &str) -> Vec<Source> {
    let linked: Vec<String> = conn
        .prepare("SELECT s.id FROM knowledge_sources s WHERE s.all_projects = 1 OR EXISTS (SELECT 1 FROM knowledge_source_links l WHERE l.source_id = s.id AND l.project_id = ?1)")
        .and_then(|mut st| st.query_map(params![project_id], |r| r.get::<_, String>(0)).map(|rows| rows.filter_map(Result::ok).collect()))
        .unwrap_or_default();
    sources(conn).into_iter().filter(|s| linked.contains(&s.id)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    pub(crate) struct Fake {
        pub docs: RefCell<Vec<(String, Doc)>>,
        pub tree: Vec<TreeDoc>,
        pub calls: RefCell<usize>,
    }

    impl Reader for Fake {
        fn outline_doc(&self, _source: &Source, id: &str) -> Result<Doc, String> {
            *self.calls.borrow_mut() += 1;
            self.docs.borrow().iter().find(|(i, _)| i == id).map(|(_, d)| d.clone()).ok_or_else(|| "404".to_string())
        }
        fn outline_tree(&self, _source: &Source) -> Result<Vec<TreeDoc>, String> {
            Ok(self.tree.clone())
        }
    }

    fn doc(title: &str, body: &str, rev: &str) -> Doc {
        Doc { title: title.into(), body: body.into(), revision: Some(rev.into()), place: String::new() }
    }

    fn tree(path: &str, id: &str) -> TreeDoc {
        TreeDoc { path: path.into(), id: id.into(), title: path.rsplit('/').next().unwrap().into(), url: format!("/doc/x-{id}") }
    }

    fn entry(role: &str, source: Option<&str>, kind: &str, value: &str) -> RoleEntry {
        RoleEntry { id: None, role: role.into(), source_id: source.map(str::to_string), kind: kind.into(), value: value.into(), label: String::new() }
    }

    fn tmp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hangar-recall-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn outline() -> Source {
        Source { id: "s1".into(), kind: "outline".into(), label: "Wiki".into(), base_url: "https://docs.acme.com".into(), token: Some("t".into()) }
    }

    fn fake() -> Fake {
        Fake {
            docs: RefCell::new(vec![("g1".into(), doc("Git", "Branches are feat/<x>.", "7")), ("c1".into(), doc("CONTEXT", "Say «route», never «path».", "3"))]),
            tree: vec![
                tree("Internal/Processes", "p0"),
                tree("Internal/Processes/Git", "g1"),
                tree("Features/FT-0001 Routes", "f1"),
                tree("Features/FT-0001 Routes/CONTEXT", "c1"),
                tree("Features/FT-0001 Routes/TASKS", "t1"),
                tree("Features/FT-0002 Maps", "f2"),
            ],
            calls: RefCell::new(0),
        }
    }

    #[test]
    fn globs_match_segments_and_depth() {
        assert!(glob_match("Features/FT-*", "Features/FT-0001 Routes"));
        assert!(!glob_match("Features/FT-*", "Features/FT-0001 Routes/CONTEXT"));
        assert!(glob_match("Features/FT-*/CONTEXT", "features/FT-0001 Routes/context"));
        assert!(glob_match("docs/**/*.md", "docs/designs/a/b.md"));
        assert!(glob_match("docs/**", "docs/x.md"));
        assert_eq!(outline_doc_id("https://docs.acme.com/doc/git-sJCUjFW3ed"), "sJCUjFW3ed");
        assert_eq!(outline_doc_id("312a542d-0258"), "312a542d-0258");
    }

    #[test]
    fn whole_roles_go_in_and_index_roles_are_listed() {
        let repo = tmp();
        std::fs::write(repo.as_path().join("CONTRIBUTING.md"), "Use conventional commits.").unwrap();
        let inputs = Inputs {
            project_id: Some("p1".into()),
            repo: Some(repo.as_path().to_path_buf()),
            roles: vec![
                entry("team_rules", Some("s1"), "pattern", "Internal/Processes/*"),
                entry("team_rules", None, "path", "CONTRIBUTING.md"),
                entry("vocabulary", Some("s1"), "pattern", "Features/FT-*/CONTEXT"),
                entry("feature_context", Some("s1"), "pattern", "Features/FT-*"),
                entry("open_decisions", None, "ref", "issues labelled decision"),
            ],
            sources: vec![outline()],
            notes: vec![],
            card: None,
        };
        let r = compose(&inputs, &fake(), None);
        assert!(r.text.contains("## Team rules"));
        assert!(r.text.contains("Branches are feat/<x>."));
        assert!(r.text.contains("Use conventional commits."));
        assert!(r.text.contains("Say «route», never «path»."));
        assert!(r.text.contains("- FT-0001 Routes — «Wiki» · https://docs.acme.com/doc/x-f1"), "{}", r.text);
        assert!(r.text.contains("- issues labelled decision"));
        assert_eq!(r.loads.len(), 3);
        assert!(r.loads.iter().any(|l| l.reference == "outline:s1:g1" && l.revision.as_deref() == Some("7")));
        assert!(r.text.find("## Team rules").unwrap() < r.text.find("## Vocabulary").unwrap());
        assert!(r.text.find("## Vocabulary").unwrap() < r.text.find("## Feature context").unwrap());
        assert!(r.text.contains("## Your notes"));
    }

    #[test]
    fn past_the_budget_documents_become_pointers() {
        let f = fake();
        f.docs.borrow_mut().push(("big".into(), doc("Handbook", &"x".repeat(BUDGET), "1")));
        let mut f2 = f;
        f2.tree.push(tree("Internal/Processes/Handbook", "big"));
        let inputs = Inputs {
            project_id: Some("p1".into()),
            repo: None,
            roles: vec![entry("team_rules", Some("s1"), "pattern", "Internal/Processes/*")],
            sources: vec![outline()],
            notes: vec![],
            card: None,
        };
        let r = compose(&inputs, &f2, None);
        assert_eq!(r.over_budget, vec!["Handbook".to_string()]);
        assert!(r.chars <= BUDGET);
        assert!(r.text.contains("Not everything fitted"));
        assert!(r.text.contains("- Handbook — «Wiki»"));
    }

    #[test]
    fn a_pattern_is_walked_from_its_fixed_part() {
        let repo = tmp();
        for i in 0..600 {
            let dir = repo.join(format!("aaa/{i}"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("x.md"), "x").unwrap();
        }
        std::fs::create_dir_all(repo.join("docs/specs")).unwrap();
        std::fs::write(repo.join("docs/specs/one.md"), "x").unwrap();
        assert_eq!(repo_glob(&repo, "docs/**"), vec!["docs/specs/one.md".to_string()]);
        assert!(repo_glob(&repo, "../**").is_empty());
    }

    #[test]
    fn an_empty_project_still_says_how_to_remember() {
        let r = compose(&Inputs { project_id: None, repo: None, roles: vec![], sources: vec![], notes: vec![], card: None }, &fake(), None);
        assert!(r.text.contains("None yet."));
        assert!(r.loads.is_empty());
    }

    #[test]
    fn agents_md_counts_when_there_is_no_claude_md() {
        let repo = tmp();
        std::fs::write(repo.as_path().join("AGENTS.md"), "Run make test.").unwrap();
        let inputs = Inputs { project_id: Some("p1".into()), repo: Some(repo.as_path().into()), roles: vec![], sources: vec![], notes: vec![], card: None };
        assert!(compose(&inputs, &fake(), None).text.contains("Run make test."));
        std::fs::write(repo.as_path().join("CLAUDE.md"), "x").unwrap();
        assert!(!compose(&inputs, &fake(), None).text.contains("Run make test."), "Claude Code reads CLAUDE.md itself");
    }

    #[test]
    fn a_generic_docs_server_is_only_pointed_at() {
        let mcp = Source { id: "s2".into(), kind: "mcp".into(), label: "Notion".into(), base_url: "https://x".into(), token: None };
        let refs = resolve(&entry("team_rules", Some("s2"), "doc", "Engineering handbook"), None, &[mcp], &fake());
        assert!(matches!(&refs[0], DocRef::Pointer { place, .. } if place.contains("«Notion»")));
    }

    #[test]
    fn a_copy_is_reused_and_changes_are_seen() {
        let conn = super::memory::tests::conn();
        let f = fake();
        let d = DocRef::Outline { source_id: "s1".into(), id: "g1".into(), title: String::new(), url: String::new() };
        read(Some(&conn as &dyn Store), "p1", &d, None, &[outline()], &f, false).unwrap();
        read(Some(&conn as &dyn Store), "p1", &d, None, &[outline()], &f, false).unwrap();
        assert_eq!(*f.calls.borrow(), 1, "a fresh copy isn't read again");
        record_loads(&conn, "t1", &[Load { reference: "outline:s1:g1".into(), title: "Git".into(), revision: Some("7".into()) }]);
        f.docs.borrow_mut()[0].1.revision = Some("8".into());
        let (changed, _) = changes(&loads_of(&conn, "t1", true), "p1", None, &[outline()], &f, Some(&conn as &dyn Store));
        assert_eq!(changed.len(), 1);
        assert!(describe_changes(&changed).contains("Git (was 7, now 8)"));
        mark_told(&conn, "t1", &[changed[0].reference.clone()]);
        assert!(loads_of(&conn, "t1", true).is_empty());
    }

    #[test]
    fn roles_are_proposed_from_names() {
        let repo = tmp();
        std::fs::write(repo.join("CONTRIBUTING.md"), "x").unwrap();
        std::fs::create_dir_all(repo.join("docs/designs")).unwrap();
        let mut f = fake();
        f.tree.push(tree("Features/FT-0001 Routes/REVIEW", "r1"));
        f.tree.push(tree("Features/FT-0002 Maps/CONTEXT", "c2"));
        let (got, notes) = propose(Some(&repo), &[outline()], &f);
        assert!(notes.is_empty());
        let has = |role: &str, value: &str| got.iter().any(|e| e.role == role && e.value == value);
        assert!(has("team_rules", "CONTRIBUTING.md"));
        assert!(has("feature_context", "docs/designs/**"));
        assert!(has("team_rules", "Internal/Processes/*"), "{got:?}");
        assert!(has("feature_context", "Features/FT-*"));
        assert!(has("vocabulary", "Features/FT-*/CONTEXT"));
        assert!(has("tasks", "Features/FT-*/TASKS"));
        assert!(has("open_decisions", "Features/FT-*/REVIEW"));
        assert_eq!(got.iter().filter(|e| e.role == "vocabulary").count(), 1, "one entry for every feature's CONTEXT");
    }

    #[test]
    fn a_card_narrows_to_its_feature_and_brings_its_block() {
        let mut f = fake();
        f.tree.push(tree("Features/FT-0002 Maps/CONTEXT", "c2"));
        f.tree.push(tree("Features/FT-0001 Routes/TASKS", "t1"));
        f.docs.borrow_mut().push(("c2".into(), doc("CONTEXT", "Say «map».", "1")));
        f.docs.borrow_mut().push(("t1".into(), doc("TASKS", "# Tasks\n## T6 Model\nfirst\n## T7 CU-9 Routes API\nDepende de: T6\n### Notes\nx\n## T8 UI\nlast", "4")));
        let feature = crate::agents::cards::FeatureLink { source_id: Some("s1".into()), pattern: "Features/FT-*".into(), path: "Features/FT-0001 Routes".into(), title: "FT-0001 Routes".into() };
        let inputs = Inputs {
            project_id: Some("p1".into()),
            repo: None,
            roles: vec![entry("vocabulary", Some("s1"), "pattern", "Features/FT-*/CONTEXT"), entry("tasks", Some("s1"), "pattern", "Features/FT-*/TASKS")],
            sources: vec![outline()],
            notes: vec![],
            card: Some(CardMemory { key: "CU-9".into(), title: "Routes API".into(), url: "https://x/t/9".into(), feature: Some(feature.clone()) }),
        };
        let r = compose(&inputs, &f, None);
        assert!(r.text.contains("Say «route», never «path»."));
        assert!(!r.text.contains("Say «map»."), "another feature's vocabulary stays out");
        assert!(r.text.contains("## Your task\n\nCU-9 — Routes API"));
        assert!(r.text.contains("Depende de: T6") && r.text.contains("### Notes") && !r.text.contains("T8 UI"), "{}", r.text);
        let options = feature_options(&[entry("feature_context", Some("s1"), "pattern", "Features/FT-*")], None, &[outline()], &f);
        assert_eq!(options.len(), 2);
        assert_eq!(narrow(&entry("vocabulary", None, "path", "Features/FT-*/CONTEXT"), &feature).value, "Features/FT-*/CONTEXT", "another source isn't narrowed");
    }

    #[test]
    fn outline_answers_are_read() {
        let json = serde_json::json!({ "data": { "id": "g1", "title": "Git", "text": "Body", "url": "/doc/git-g1", "updatedAt": "2026-12-01T00:00:00Z", "revision": 12 } });
        let d = parse_outline_doc(&json, "https://docs.acme.com").unwrap();
        assert_eq!((d.title.as_str(), d.revision.as_deref(), d.place.as_str()), ("Git", Some("12"), "https://docs.acme.com/doc/git-g1"));
        let mut out = Vec::new();
        flatten_tree("Features", &serde_json::json!([{ "id": "f1", "title": "FT-1", "url": "/doc/a", "children": [{ "id": "c1", "title": "CONTEXT", "url": "/doc/b", "children": [] }] }]), &mut out);
        assert_eq!(out[1].path, "Features/FT-1/CONTEXT");
    }
}
