//! Recursive file-tree building and rendering.
//!
//! The panel has no "give me the whole tree" endpoint, so the tree is assembled from
//! `files/list` calls, breadth-first, with a depth limit and a global entry budget. Both
//! limits exist so that pointing this at a server with a 200k-file world directory cannot
//! turn into an unbounded number of API calls.

use crate::error::Result;
use crate::model::{DirectoryEntry, human_bytes};
use crate::panel::{DIRECTORY_PAGE_SIZE, PanelClient};
use crate::remotepath;

/// Hard ceiling on the requested depth.
pub const MAX_DEPTH: u32 = 10;
/// Hard ceiling on how many entries a single tree may contain.
pub const MAX_ENTRIES: u32 = 20_000;

#[derive(Debug, Clone)]
pub struct TreeOptions {
    /// How many levels below the root to descend. `1` lists only the root's children.
    pub max_depth: u32,
    /// Stop after this many entries.
    pub max_entries: u32,
    /// Include files; when false only directories are reported.
    pub include_files: bool,
}

impl Default for TreeOptions {
    fn default() -> Self {
        Self {
            max_depth: 3,
            max_entries: 2_000,
            include_files: true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TreeNode {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub kind: &'static str,
    pub size: u64,
    pub parent: Option<usize>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TreeStats {
    pub files: u64,
    pub directories: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone)]
pub struct FileTree {
    /// Normalized remote root the tree was built from.
    pub root: String,
    /// Flat node list; `nodes[0]` is the root itself.
    pub nodes: Vec<TreeNode>,
    pub stats: TreeStats,
    /// True when a limit stopped the walk early.
    pub truncated: bool,
    /// Human-readable caveats (limits hit, directories skipped).
    pub notes: Vec<String>,
}

/// Walk a remote directory tree.
pub async fn build(
    client: &PanelClient,
    server: &str,
    root: &str,
    options: &TreeOptions,
) -> Result<FileTree> {
    let root = remotepath::normalize(root)?;
    let max_depth = options.max_depth.min(MAX_DEPTH);
    let budget = options.max_entries.min(MAX_ENTRIES);

    let mut tree = FileTree {
        root: root.clone(),
        nodes: vec![TreeNode {
            name: root.clone(),
            path: root.clone(),
            is_dir: true,
            kind: "dir",
            size: 0,
            parent: None,
        }],
        stats: TreeStats::default(),
        truncated: false,
        notes: Vec::new(),
    };

    // Breadth-first queue of (node index, depth of that node).
    let mut queue: std::collections::VecDeque<(usize, u32)> = std::collections::VecDeque::new();
    queue.push_back((0, 0));

    let mut depth_limited_dirs = 0u64;

    while let Some((index, depth)) = queue.pop_front() {
        if tree.nodes.len() as u64 >= budget as u64 {
            tree.truncated = true;
            break;
        }

        let directory = tree.nodes[index].path.clone();
        let listed = list_all_entries(client, server, &directory, budget).await;

        // A directory we cannot read must not abort the whole tree — the caller usually
        // wants to know about the rest of the server. The *root* is different: if the
        // caller asked for a path that does not exist, that is an error worth surfacing.
        let entries = match listed {
            Ok(entries) => entries,
            Err(err) if index == 0 => return Err(err),
            Err(err) => {
                tree.notes
                    .push(format!("could not list {directory}: {err}"));
                continue;
            }
        };

        for entry in entries {
            if tree.nodes.len() as u64 >= budget as u64 {
                tree.truncated = true;
                break;
            }

            let is_dir = entry.directory;
            if !is_dir && !options.include_files {
                continue;
            }

            let path = remotepath::join(&directory, &entry.name);
            let size = entry.effective_size();
            let node_index = tree.nodes.len();
            tree.nodes.push(TreeNode {
                name: entry.name.clone(),
                path: path.clone(),
                is_dir,
                kind: entry.kind(),
                size,
                parent: Some(index),
            });

            if is_dir {
                tree.stats.directories += 1;
                if depth + 1 < max_depth {
                    queue.push_back((node_index, depth + 1));
                } else {
                    depth_limited_dirs += 1;
                }
            } else {
                tree.stats.files += 1;
                tree.stats.bytes += size;
            }
        }
    }

    if tree.truncated {
        tree.notes.push(format!(
            "stopped after the {budget}-entry budget; pass a smaller `path` or a lower `depth` to see deeper"
        ));
    }
    if depth_limited_dirs > 0 {
        tree.notes.push(format!(
            "{depth_limited_dirs} directories are shown but not expanded because `depth` is {max_depth}"
        ));
    }

    Ok(tree)
}

/// Page through every entry of one directory.
async fn list_all_entries(
    client: &PanelClient,
    server: &str,
    directory: &str,
    budget: u32,
) -> Result<Vec<DirectoryEntry>> {
    let mut collected = Vec::new();
    let mut page = 1i64;
    loop {
        let listing = client
            .list_directory(server, directory, page, DIRECTORY_PAGE_SIZE)
            .await?;

        let received = listing.entries.data.len();
        let total = listing.entries.total;
        collected.extend(listing.entries.data);

        if received == 0
            || page * DIRECTORY_PAGE_SIZE >= total
            || collected.len() as u64 >= budget as u64
        {
            break;
        }
        page += 1;
    }
    Ok(collected)
}

impl FileTree {
    /// Render the tree as indented text with sizes.
    #[must_use]
    pub fn render(&self) -> String {
        let mut children: Vec<Vec<usize>> = vec![Vec::new(); self.nodes.len()];
        for (index, node) in self.nodes.iter().enumerate() {
            if let Some(parent) = node.parent {
                children[parent].push(index);
            }
        }
        for list in children.iter_mut() {
            list.sort_by(|a, b| {
                let left = &self.nodes[*a];
                let right = &self.nodes[*b];
                right
                    .is_dir
                    .cmp(&left.is_dir)
                    .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
            });
        }

        let mut out = String::new();
        out.push_str(&format!("{}  —  {}\n", self.root, self.summary()));
        render_children(&self.nodes, &children, 0, "", &mut out);
        out
    }

    /// One-line summary of counts and total size.
    #[must_use]
    pub fn summary(&self) -> String {
        let mut text = format!(
            "{} directories, {} files, {}",
            self.stats.directories,
            self.stats.files,
            human_bytes(self.stats.bytes)
        );
        if self.truncated {
            text.push_str(" (truncated)");
        }
        text
    }
}

fn render_children(
    nodes: &[TreeNode],
    children: &[Vec<usize>],
    index: usize,
    prefix: &str,
    out: &mut String,
) {
    let list = &children[index];
    for (position, child_index) in list.iter().enumerate() {
        let node = &nodes[*child_index];
        let last = position + 1 == list.len();
        let connector = if last { "└── " } else { "├── " };
        let suffix = if node.is_dir {
            "/".to_string()
        } else if node.kind == "link" {
            "  → symlink".to_string()
        } else {
            format!("  {}", human_bytes(node.size))
        };
        out.push_str(&format!("{prefix}{connector}{}{suffix}\n", node.name));

        if node.is_dir {
            let child_prefix = format!("{prefix}{}", if last { "    " } else { "│   " });
            render_children(nodes, children, *child_index, &child_prefix, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_tree() -> FileTree {
        let mut nodes = vec![TreeNode {
            name: "/".into(),
            path: "/".into(),
            is_dir: true,
            kind: "dir",
            size: 0,
            parent: None,
        }];
        let mut add = |name: &str, is_dir: bool, size: u64, parent: usize| {
            let index = nodes.len();
            nodes.push(TreeNode {
                name: name.to_string(),
                path: format!("/{name}"),
                is_dir,
                kind: if is_dir { "dir" } else { "file" },
                size,
                parent: Some(parent),
            });
            index
        };
        let plugins = add("plugins", true, 0, 0);
        add("server.jar", false, 1024, 0);
        add("config.yml", false, 2048, plugins);

        FileTree {
            root: "/".into(),
            nodes,
            stats: TreeStats {
                files: 2,
                directories: 1,
                bytes: 3072,
            },
            truncated: false,
            notes: Vec::new(),
        }
    }

    #[test]
    fn renders_nested_entries_with_directories_first() {
        let text = sample_tree().render();
        let plugins_at = text.find("plugins/").unwrap();
        let jar_at = text.find("server.jar").unwrap();
        assert!(plugins_at < jar_at, "directories should sort before files");
        assert!(text.contains("config.yml"));
        assert!(text.contains("2.0 KiB"));
    }

    #[test]
    fn summarises_counts() {
        assert_eq!(sample_tree().summary(), "1 directories, 2 files, 3.0 KiB");
    }
}
